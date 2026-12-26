//! One track in; everything analysis knows about it out.
//!
//! The file is decoded once (read-only), down-mixed, and streamed into two resamplers: 16 kHz
//! for EffNet (the Essentia-exact path) and 22.05 kHz for bliss. Only the 16 kHz signal is kept
//! until the end, and at most [`MAX_SECONDS`] of it.

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use vinile_playback::decode::{Decoder, DecoderOptions, PcmFormat};

use crate::effnet::{EffNet, EffNetOutput, Head};
use crate::gpu::Gpu;
use crate::maest::{self, Maest};
use crate::mel::{self, MelFrontend};
use crate::models::{self, EFFNET};
use crate::resample::{Linear, ToBliss};

/// Bump when the pipeline changes in a way that changes results: everything is analysed again.
pub const VERSION: i64 = 1;

/// Longer files (DJ mixes, live sets) are analysed on their first 15 minutes.
pub const MAX_SECONDS: f64 = 15.0 * 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Mood {
    Happy,
    Sad,
    Relaxed,
    Aggressive,
    Party,
    Danceable,
    Acoustic,
    Electronic,
}

impl Mood {
    pub const ALL: [Mood; 8] = [Mood::Happy, Mood::Sad, Mood::Relaxed, Mood::Aggressive, Mood::Party, Mood::Danceable, Mood::Acoustic, Mood::Electronic];

    pub fn id(self) -> &'static str {
        match self {
            Mood::Happy => "happy",
            Mood::Sad => "sad",
            Mood::Relaxed => "relaxed",
            Mood::Aggressive => "aggressive",
            Mood::Party => "party",
            Mood::Danceable => "danceable",
            Mood::Acoustic => "acoustic",
            Mood::Electronic => "electronic",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mood::Happy => "Happy",
            Mood::Sad => "Sad",
            Mood::Relaxed => "Relaxed",
            Mood::Aggressive => "Aggressive",
            Mood::Party => "Party",
            Mood::Danceable => "Danceable",
            Mood::Acoustic => "Acoustic",
            Mood::Electronic => "Electronic",
        }
    }

    pub fn from_id(s: &str) -> Option<Mood> {
        Mood::ALL.into_iter().find(|m| m.id() == s)
    }

    pub fn ix(self) -> usize {
        self as usize
    }

    /// The head's model file, and which of its two outputs is this mood.
    fn model(self) -> (&'static str, usize) {
        match self {
            Mood::Happy => ("mood_happy-discogs-effnet-1.onnx", 0),
            Mood::Sad => ("mood_sad-discogs-effnet-1.onnx", 1),
            Mood::Relaxed => ("mood_relaxed-discogs-effnet-1.onnx", 1),
            Mood::Aggressive => ("mood_aggressive-discogs-effnet-1.onnx", 0),
            Mood::Party => ("mood_party-discogs-effnet-1.onnx", 1),
            Mood::Danceable => ("danceability-discogs-effnet-1.onnx", 0),
            Mood::Acoustic => ("mood_acoustic-discogs-effnet-1.onnx", 0),
            Mood::Electronic => ("mood_electronic-discogs-effnet-1.onnx", 0),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TrackAnalysis {
    /// Mean Discogs-EffNet embedding (1280).
    pub embedding: Vec<f32>,
    /// Mean Discogs style activations (400, in the model's class order).
    pub styles: Vec<f32>,
    /// Probability of each [`Mood`], in `Mood::ALL` order.
    pub moods: [f32; 8],
    /// bliss features (tempo, timbre, loudness, chroma); `None` when bliss could not tell.
    pub bliss: Option<Vec<f32>>,
    /// Seconds of audio analysed.
    pub seconds: f64,
}

/// Analysis was stopped (pause, quit) before the track was done.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// A model could not be loaded: nothing to do with the track (don't mark it failed).
#[derive(Debug)]
pub struct ModelUnavailable(pub String);

impl std::fmt::Display for ModelUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ModelUnavailable {}

pub struct Analyzer {
    effnet: EffNet,
    heads: Vec<Head>,
    fe: MelFrontend,
    dir: std::path::PathBuf,
    /// MAEST on the processor, loaded the first time it is needed (about 0.35 GB).
    maest: std::sync::OnceLock<Result<Maest, String>>,
}

/// A track's MAEST embedding.
#[derive(Debug, Clone)]
pub struct MaestAnalysis {
    pub embedding: Vec<f32>,
    /// Seconds of audio analysed.
    pub seconds: f64,
}

/// Numbers all of them: one NaN in a track's results would spread to everything compared with
/// it.
fn finite(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

/// Interleaved PCM bytes → mono f32, as Essentia's `MonoMixer` does it (`(L + R) / 2`).
/// Float samples that are no numbers (a damaged file) are silence.
fn to_mono(bytes: &[u8], format: PcmFormat, channels: usize, out: &mut Vec<f32>) {
    out.clear();
    let sample = |b: &[u8]| -> f32 {
        match format {
            PcmFormat::S16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            PcmFormat::S32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0,
            PcmFormat::F32 => {
                let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                if v.is_finite() { v } else { 0.0 }
            }
        }
    };
    let w = format.bytes();
    let frame = w * channels.max(1);
    for f in bytes.chunks_exact(frame) {
        match channels {
            1 => out.push(sample(f)),
            2 => out.push((sample(&f[..w]) + sample(&f[w..])) * 0.5),
            n => out.push(f.chunks_exact(w).map(sample).sum::<f32>() / n as f32),
        }
    }
}

/// The file's first [`MAX_SECONDS`], mono at 16 kHz (as for EffNet), checking `cancel` between
/// decoded blocks.
fn decode_16k(path: &Path, cancel: &dyn Fn() -> bool) -> Result<Vec<f32>> {
    let mut dec = Decoder::open(path, DecoderOptions::default())?;
    let spec = dec.info().spec;
    let mut lin = Linear::new(spec.rate, mel::SAMPLE_RATE as u32);
    let max_frames = (MAX_SECONDS * spec.rate as f64) as usize;
    let (mut a16, mut bytes, mut mono) = (Vec::new(), Vec::new(), Vec::new());
    let mut frames = 0usize;
    loop {
        if cancel() {
            return Err(Cancelled.into());
        }
        bytes.clear();
        match dec.next_block(&mut bytes) {
            Ok(Some(_)) => {}
            Ok(None) => break,
            // A damaged packet late in a file: what came before it.
            Err(e) if frames as f64 > 30.0 * spec.rate as f64 => {
                tracing::info!("{}: decoding stopped early: {e}", path.display());
                break;
            }
            Err(e) => return Err(e.into()),
        }
        to_mono(&bytes, spec.format, spec.channels as usize, &mut mono);
        frames += mono.len();
        lin.push(&mono, &mut a16);
        if frames >= max_frames {
            break;
        }
    }
    lin.finish(&mut a16);
    Ok(a16)
}

impl Analyzer {
    /// Load the models from `dir` (see [`crate::models`]).
    pub fn load(dir: &Path) -> Result<Self> {
        let effnet = EffNet::load(&dir.join(EFFNET), 16)?;
        let heads = Mood::ALL
            .iter()
            .map(|m| {
                let (file, positive) = m.model();
                Head::load(&dir.join(file), 64, positive)
            })
            .collect::<Result<_>>()?;
        Ok(Analyzer { effnet, heads, fe: MelFrontend::new(), dir: dir.to_path_buf(), maest: std::sync::OnceLock::new() })
    }

    /// The processor's EffNet (to check the graphics card against).
    pub fn effnet(&self) -> &EffNet {
        &self.effnet
    }

    /// MAEST on the processor (loaded on first use).
    pub fn maest_cpu(&self) -> Result<&Maest> {
        self.maest
            .get_or_init(|| {
                let t = std::time::Instant::now();
                let m = Maest::load(&self.dir.join(models::MAEST.file)).map_err(|e| format!("{e:#}"));
                tracing::info!("MAEST loaded for the processor in {:.1} s", t.elapsed().as_secs_f64());
                m
            })
            .as_ref()
            .map_err(|e| ModelUnavailable(format!("MAEST could not be loaded: {e}")).into())
    }

    /// One file's MAEST embedding. With `gpu` (that has MAEST), the network runs on the
    /// graphics card; if that fails, on the processor.
    pub fn analyze_maest(&self, path: &Path, cancel: &dyn Fn() -> bool, gpu: Option<&Gpu>) -> Result<MaestAnalysis> {
        let a16 = decode_16k(path, cancel)?;
        let seconds = a16.len() as f64 / mel::SAMPLE_RATE as f64;
        let m = self.fe.compute(&a16);
        drop(a16);
        let (n, windows) = maest::windows(&m);
        drop(m);
        if n == 0 {
            bail!("too short to analyse ({seconds:.1} s)");
        }
        if cancel() {
            return Err(Cancelled.into());
        }
        let numbers = |out: Vec<f32>| if finite(&out) { Ok(out) } else { Err("the graphics card gave no numbers".to_string()) };
        let per_window = match gpu.filter(|g| g.has_maest()).map(|g| g.run_maest(n, &windows).and_then(numbers)) {
            Some(Ok(out)) => out,
            Some(Err(e)) => {
                tracing::debug!("{}: MAEST on the processor instead ({e})", path.display());
                self.maest_cpu()?.run(n, &windows, cancel)?
            }
            None => self.maest_cpu()?.run(n, &windows, cancel)?,
        };
        let embedding = maest::mean(n, &per_window);
        if !finite(&embedding) {
            bail!("its audio gives no usable result");
        }
        Ok(MaestAnalysis { embedding, seconds })
    }

    /// Analyse one file. `cancel` is checked between decoded blocks. With `gpu`, the network
    /// runs on the graphics card; if that fails, on the processor (same results either way).
    pub fn analyze(&self, path: &Path, cancel: &dyn Fn() -> bool, gpu: Option<&Gpu>) -> Result<TrackAnalysis> {
        let mut dec = Decoder::open(path, DecoderOptions::default())?;
        let spec = dec.info().spec;
        let channels = spec.channels as usize;
        let mut lin = Linear::new(spec.rate, mel::SAMPLE_RATE as u32);
        let mut to_bliss = ToBliss::new(spec.rate)?;
        let mut bliss = bliss_audio::Analyzer::new().map_err(|e| anyhow!("bliss: {e}"))?;
        // bliss down-mixes stereo as (L + R)·√2/2, like ffmpeg.
        let bliss_gain = if channels == 2 { std::f32::consts::SQRT_2 } else { 1.0 };
        let max_frames = (MAX_SECONDS * spec.rate as f64) as usize;

        let mut a16 = Vec::new();
        let (mut bytes, mut mono, mut scaled) = (Vec::new(), Vec::new(), Vec::new());
        let mut frames = 0usize;
        loop {
            if cancel() {
                return Err(Cancelled.into());
            }
            bytes.clear();
            match dec.next_block(&mut bytes) {
                Ok(Some(_)) => {}
                Ok(None) => break,
                // A damaged packet late in a file: analyse what came before it.
                Err(e) if frames as f64 > 30.0 * spec.rate as f64 => {
                    tracing::info!("{}: decoding stopped early: {e}", path.display());
                    break;
                }
                Err(e) => return Err(e.into()),
            }
            to_mono(&bytes, spec.format, channels, &mut mono);
            frames += mono.len();
            lin.push(&mono, &mut a16);
            scaled.clear();
            scaled.extend(mono.iter().map(|s| s * bliss_gain));
            to_bliss.push(&scaled, &mut |s| bliss.push(s).map_err(|e| anyhow!("bliss: {e}")))?;
            if frames >= max_frames {
                break;
            }
        }
        lin.finish(&mut a16);
        to_bliss.finish(&mut |s| bliss.push(s).map_err(|e| anyhow!("bliss: {e}")))?;
        let bliss = bliss.finish().ok().map(|a| a.as_vec()).filter(|b| finite(b));
        let seconds = a16.len() as f64 / mel::SAMPLE_RATE as f64;

        let m = self.fe.compute(&a16);
        drop(a16);
        let (n, patches) = mel::patches(&m);
        drop(m);
        if n == 0 {
            bail!("too short to analyse ({seconds:.1} s)");
        }
        if cancel() {
            return Err(Cancelled.into());
        }
        let numbers = |out: EffNetOutput| if finite(&out.embeddings) && finite(&out.styles) { Ok(out) } else { Err("the graphics card gave no numbers".to_string()) };
        let out = match gpu.map(|g| g.run(n, &patches).and_then(numbers)) {
            Some(Ok(out)) => out,
            Some(Err(e)) => {
                tracing::debug!("{}: on the processor instead ({e})", path.display());
                self.effnet.run(n, &patches)?
            }
            None => self.effnet.run(n, &patches)?,
        };
        let mut moods = [0f32; 8];
        for (i, h) in self.heads.iter().enumerate() {
            moods[i] = h.predict_mean(&out.embeddings)?;
        }
        let (embedding, styles) = (out.mean_embedding(), out.mean_styles());
        if !(finite(&embedding) && finite(&styles) && finite(&moods)) {
            bail!("its audio gives no usable result");
        }
        Ok(TrackAnalysis { embedding, styles, moods, bliss, seconds })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_that_are_no_numbers_are_silence() {
        let bytes: Vec<u8> = [0.5f32, -0.25, f32::NAN, 0.5, f32::INFINITY, f32::NEG_INFINITY].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut out = Vec::new();
        to_mono(&bytes, PcmFormat::F32, 1, &mut out);
        assert_eq!(out, [0.5, -0.25, 0.0, 0.5, 0.0, 0.0]);
        to_mono(&bytes, PcmFormat::F32, 2, &mut out);
        assert_eq!(out, [0.125, 0.25, 0.0]);
        to_mono(&bytes, PcmFormat::F32, 3, &mut out);
        assert!(finite(&out) && out.len() == 2);
    }
}
