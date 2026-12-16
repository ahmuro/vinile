//! Mel-spectrogram front end compatible with Essentia's `TensorflowInputMusiCNN`, which is what
//! the Discogs-EffNet models were trained on:
//!
//! * 16 kHz mono input, frames of 512 samples, hop 256, the first frame centred on sample 0
//!   (Essentia `FrameCutter` defaults: 256 zeros before the signal, partial frames zero-padded)
//! * symmetric Hann window (not normalised) → magnitude spectrum (257 bins)
//! * 96 triangular bands on the Slaney mel scale over 0–8000 Hz, `unit_tri` normalisation,
//!   applied to the power spectrum
//! * `log10(1 + 10000·x)`
//!
//! Arithmetic follows Essentia's single-precision (`Real = float`) code paths where that matters
//! for bit-level parity (band edges are accumulated in f32 exactly like `MelBands`).

use std::sync::Arc;

use realfft::{RealFftPlanner, RealToComplex};

pub const SAMPLE_RATE: f32 = 16_000.0;
pub const FRAME_SIZE: usize = 512;
pub const HOP_SIZE: usize = 256;
pub const N_BANDS: usize = 96;
pub const PATCH_FRAMES: usize = 128;
pub const PATCH_HOP: usize = 62;
const N_BINS: usize = FRAME_SIZE / 2 + 1;

struct Band {
    first_bin: usize,
    weights: Vec<f32>,
}

pub struct MelFrontend {
    window: Vec<f32>,
    bands: Vec<Band>,
    fft: Arc<dyn RealToComplex<f32>>,
}

impl Default for MelFrontend {
    fn default() -> Self {
        Self::new()
    }
}

impl MelFrontend {
    pub fn new() -> Self {
        // Essentia Windowing::hann (symmetric): 0.5 - 0.5 cos(2πi / (N-1)), computed in double.
        let window = (0..FRAME_SIZE)
            .map(|i| {
                (0.5 - 0.5 * ((2.0 * std::f64::consts::PI * i as f64) / (FRAME_SIZE as f64 - 1.0)).cos())
                    as f32
            })
            .collect();
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FRAME_SIZE);
        MelFrontend { window, bands: build_bands(), fft }
    }

    /// Number of frames Essentia's `FrameCutter` (defaults) yields for `n` samples:
    /// frames continue while the frame start (k·hop − frame/2) lies inside the signal.
    pub fn frame_count(n: usize) -> usize {
        if n == 0 { 0 } else { n.div_ceil(HOP_SIZE) + 1 }
    }

    /// Compute all mel frames for a 16 kHz mono signal. Output is `[frames][96]`, row-major.
    pub fn compute(&self, audio: &[f32]) -> Vec<f32> {
        let n_frames = Self::frame_count(audio.len());
        let mut out = vec![0f32; n_frames * N_BANDS];
        let mut frame = vec![0f32; FRAME_SIZE];
        let mut spectrum = self.fft.make_output_vec();
        let mut scratch = self.fft.make_scratch_vec();
        let mut power = [0f32; N_BINS];

        for k in 0..n_frames {
            // Frame k covers [k·hop − 256, k·hop + 256), zero outside the signal.
            let start = (k * HOP_SIZE) as isize - (FRAME_SIZE / 2) as isize;
            for (i, s) in frame.iter_mut().enumerate() {
                let idx = start + i as isize;
                let x = if idx >= 0 && (idx as usize) < audio.len() { audio[idx as usize] } else { 0.0 };
                *s = x * self.window[i];
            }
            // (Essentia applies a zero-phase rotation here; it does not change the magnitude.)
            self.fft
                .process_with_scratch(&mut frame, &mut spectrum, &mut scratch)
                .expect("fft size");
            for (p, c) in power.iter_mut().zip(&spectrum) {
                // Spectrum outputs |X|; MelBands(type=power) squares it.
                let mag = (c.re * c.re + c.im * c.im).sqrt();
                *p = mag * mag;
            }
            let row = &mut out[k * N_BANDS..(k + 1) * N_BANDS];
            for (b, band) in self.bands.iter().enumerate() {
                let mut acc = 0f32;
                for (j, w) in band.weights.iter().enumerate() {
                    acc += power[band.first_bin + j] * w;
                }
                row[b] = (acc * 10000.0 + 1.0).log10();
            }
        }
        out
    }
}

fn hz_to_mel_slaney(hz: f32) -> f32 {
    let min_log_hz = 1000.0f32;
    let lin_slope = 3.0f32 / 200.0;
    if hz < min_log_hz {
        hz * lin_slope
    } else {
        let min_log_mel = min_log_hz * lin_slope;
        let log_step = 6.4f32.ln() / 27.0;
        min_log_mel + (hz / min_log_hz).ln() / log_step
    }
}

fn mel_to_hz_slaney(mel: f32) -> f32 {
    let min_log_hz = 1000.0f32;
    let lin_slope = 3.0f32 / 200.0;
    let min_log_mel = min_log_hz * lin_slope;
    if mel < min_log_mel {
        mel / lin_slope
    } else {
        let log_step = 6.4f32.ln() / 27.0;
        min_log_hz * ((mel - min_log_mel) * log_step).exp()
    }
}

/// Port of Essentia `MelBands::calculateFilterFrequencies` + `TriangularBands::createFilters`
/// (linear weighting, `unit_tri` normalisation).
fn build_bands() -> Vec<Band> {
    let low_mel = hz_to_mel_slaney(0.0);
    let high_mel = hz_to_mel_slaney(SAMPLE_RATE / 2.0);
    let inc = (high_mel - low_mel) / (N_BANDS as f32 + 1.0);
    let mut freqs = Vec::with_capacity(N_BANDS + 2);
    let mut mel = low_mel;
    for _ in 0..N_BANDS + 2 {
        freqs.push(mel_to_hz_slaney(mel));
        mel += inc; // accumulated in f32, as in Essentia
    }

    let freq_scale = (SAMPLE_RATE / 2.0) / (N_BINS as f32 - 1.0);
    (0..N_BANDS)
        .map(|i| {
            let (f0, f1, f2) = (freqs[i], freqs[i + 1], freqs[i + 2]);
            let step1 = f1 - f0;
            let step2 = f2 - f1;
            let jbegin = (f0 / freq_scale).ceil() as usize;
            let jend = ((f2 / freq_scale).floor() as usize).min(N_BINS - 1);
            let norm = (step1 + step2) / 2.0;
            let weights = (jbegin..=jend)
                .map(|j| {
                    let bin = j as f32 * freq_scale;
                    let w = if bin < f1 { (bin - f0) / step1 } else { (f2 - bin) / step2 };
                    w / norm
                })
                .collect();
            Band { first_bin: jbegin, weights }
        })
        .collect()
}

/// Split mel frames into EffNet input patches (`[n][128][96]`, row-major). Essentia's default
/// `lastPatchMode = "discard"`: an incomplete final patch is dropped.
pub fn patches(mel: &[f32]) -> (usize, Vec<f32>) {
    let frames = mel.len() / N_BANDS;
    if frames < PATCH_FRAMES {
        return (0, Vec::new());
    }
    let n = 1 + (frames - PATCH_FRAMES) / PATCH_HOP;
    let mut out = Vec::with_capacity(n * PATCH_FRAMES * N_BANDS);
    for p in 0..n {
        let s = p * PATCH_HOP * N_BANDS;
        out.extend_from_slice(&mel[s..s + PATCH_FRAMES * N_BANDS]);
    }
    (n, out)
}
