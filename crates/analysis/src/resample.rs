//! Down-mixing and resampling exactly as Essentia's `MonoLoader(resampleQuality=4)` does it,
//! because the EffNet models were trained on audio prepared that way:
//!
//! * stereo → mono: `(L + R) · 0.5`
//! * resampling: libsamplerate `SRC_LINEAR` (quality 4), including its one-sample start-up
//!   delay (the converter interpolates from an initial value of 0 before the first sample) and
//!   Essentia's single-precision conversion ratio.

/// Interleaved samples (any channel count) → mono, Essentia `MonoMixer(type="mix")`.
pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    match channels {
        0 => Vec::new(),
        1 => interleaved.to_vec(),
        2 => interleaved.as_chunks::<2>().0.iter().map(|f| (f[0] + f[1]) * 0.5).collect(),
        n => interleaved
            .chunks_exact(n)
            .map(|f| f.iter().sum::<f32>() / n as f32)
            .collect(),
    }
}

/// libsamplerate's `fmod_one`.
fn fmod_one(x: f64) -> f64 {
    let r = x - x.round_ties_even();
    if r < 0.0 { r + 1.0 } else { r }
}

/// Port of libsamplerate's linear converter (`src_linear.c`) for one channel, whole signal.
pub fn linear(input: &[f32], in_rate: u32, out_rate: u32) -> Vec<f32> {
    if in_rate == out_rate || input.is_empty() {
        return input.to_vec();
    }
    // Essentia computes the factor in single precision.
    let ratio = (out_rate as f32 / in_rate as f32) as f64;
    let step = 1.0 / ratio;
    let n_in = input.len();
    let mut out = Vec::with_capacity((n_in as f64 * ratio) as usize + 4);

    let last_value = 0.0f64; // converter state before the first sample
    let mut idx = 0.0f64;
    let mut in_used = 0usize;

    // Samples before the first input sample.
    while idx < 1.0 {
        if in_used as f64 + (1.0 + idx) >= n_in as f64 {
            break;
        }
        out.push((last_value + idx * (input[0] as f64 - last_value)) as f32);
        idx += step;
    }
    let rem = fmod_one(idx);
    in_used += (idx - rem).round_ties_even() as usize;
    idx = rem;

    // Main loop (nothing to interpolate from in a signal of one sample).
    while in_used > 0 && (in_used as f64 + idx) < n_in as f64 {
        let a = input[in_used - 1] as f64;
        let b = input[in_used] as f64;
        out.push((a + idx * (b - a)) as f32);
        idx += step;
        let rem = fmod_one(idx);
        in_used += (idx - rem).round_ties_even() as usize;
        idx = rem;
    }
    out
}

/// [`linear`] fed in pieces: the same output, sample for sample, without holding the whole
/// signal (a long 96 kHz file would not fit comfortably in memory several times over).
pub struct Linear {
    step: f64,
    /// Input samples from absolute index `base` on (only the last few are kept).
    buf: Vec<f32>,
    base: usize,
    received: usize,
    in_used: usize,
    idx: f64,
    first_phase: bool,
    passthrough: bool,
}

impl Linear {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let ratio = (out_rate as f32 / in_rate.max(1) as f32) as f64;
        Linear {
            step: 1.0 / ratio,
            buf: Vec::new(),
            base: 0,
            received: 0,
            in_used: 0,
            idx: 0.0,
            first_phase: true,
            passthrough: in_rate == out_rate,
        }
    }

    fn at(&self, i: usize) -> f64 {
        self.buf[i - self.base] as f64
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);
        self.received += input.len();
        self.run(false, out);
    }

    pub fn finish(mut self, out: &mut Vec<f32>) {
        if !self.passthrough {
            self.run(true, out);
        }
    }

    /// The loops of [`linear`]. Before the end, a sample is produced only once the input it
    /// needs (and one more, so the end-of-signal test can't differ) has arrived.
    fn run(&mut self, last: bool, out: &mut Vec<f32>) {
        let n = self.received;
        if self.first_phase {
            while self.idx < 1.0 {
                let enough = (self.in_used as f64 + (1.0 + self.idx)) < n as f64;
                if !enough {
                    if last {
                        break;
                    }
                    return;
                }
                // (Written as libsamplerate does, from the state before the signal: 0.)
                let (last_value, first) = (0.0f64, self.at(0));
                out.push((last_value + self.idx * (first - last_value)) as f32);
                self.idx += self.step;
            }
            let rem = fmod_one(self.idx);
            self.in_used += (self.idx - rem).round_ties_even() as usize;
            self.idx = rem;
            self.first_phase = false;
        }
        loop {
            let go = if last { (self.in_used as f64 + self.idx) < n as f64 } else { self.in_used + 1 < n };
            if !go || self.in_used == 0 {
                break;
            }
            let a = self.at(self.in_used - 1);
            let b = self.at(self.in_used);
            out.push((a + self.idx * (b - a)) as f32);
            self.idx += self.step;
            let rem = fmod_one(self.idx);
            self.in_used += (self.idx - rem).round_ties_even() as usize;
            self.idx = rem;
        }
        // Keep from the sample before the next one needed.
        let keep_from = self.in_used.saturating_sub(1).max(self.base).min(self.received);
        if keep_from > self.base && !self.first_phase {
            self.buf.drain(..keep_from - self.base);
            self.base = keep_from;
        }
    }
}

/// Resampling to 22 050 Hz for bliss, as bliss's own decoder does it (rubato FFT resampler,
/// chunks of 4096, 4 sub-chunks), fed in pieces.
pub struct ToBliss {
    resampler: Option<rubato::Fft<f32>>,
    delay: usize,
    chunk_in: usize,
    chunk_out: usize,
    input: Vec<f32>,
    output: Vec<f32>,
    input_len: usize,
    raw_output_len: usize,
}

pub const BLISS_RATE: u32 = 22_050;
const BLISS_CHUNK: usize = 4096;

impl ToBliss {
    pub fn new(in_rate: u32) -> anyhow::Result<Self> {
        use rubato::Resampler;
        if in_rate == BLISS_RATE {
            return Ok(ToBliss { resampler: None, delay: 0, chunk_in: 0, chunk_out: 0, input: Vec::new(), output: Vec::new(), input_len: 0, raw_output_len: 0 });
        }
        let r = rubato::Fft::new(in_rate as usize, BLISS_RATE as usize, BLISS_CHUNK, 4, 1, rubato::FixedSync::Input)
            .map_err(|e| anyhow::anyhow!("resampler: {e}"))?;
        let delay = r.output_delay();
        let chunk_out = r.output_frames_max();
        let chunk_in = r.input_frames_next();
        Ok(ToBliss {
            resampler: Some(r),
            delay,
            chunk_in,
            chunk_out,
            input: Vec::with_capacity(chunk_in),
            output: vec![0.0; chunk_out],
            input_len: 0,
            raw_output_len: 0,
        })
    }

    pub fn push(&mut self, mut samples: &[f32], sink: &mut dyn FnMut(&[f32]) -> anyhow::Result<()>) -> anyhow::Result<()> {
        if self.resampler.is_none() {
            return sink(samples);
        }
        self.input_len += samples.len();
        while !samples.is_empty() {
            let taken = (self.chunk_in - self.input.len()).min(samples.len());
            self.input.extend_from_slice(&samples[..taken]);
            samples = &samples[taken..];
            if self.input.len() == self.chunk_in {
                self.process(None, usize::MAX, sink)?;
                self.input.clear();
            }
        }
        Ok(())
    }

    pub fn finish(mut self, sink: &mut dyn FnMut(&[f32]) -> anyhow::Result<()>) -> anyhow::Result<()> {
        use rubato::Resampler;
        let Some(r) = self.resampler.as_ref() else { return Ok(()) };
        let expected = (r.resample_ratio() * self.input_len as f64).ceil() as usize;
        let end = expected + self.delay;
        if !self.input.is_empty() {
            let partial = self.input.len();
            self.process(Some(partial), end, sink)?;
            self.input.clear();
        }
        self.input.resize(self.chunk_in, 0.0);
        while self.raw_output_len < end {
            self.process(Some(0), end, sink)?;
        }
        Ok(())
    }

    fn process(&mut self, partial: Option<usize>, end: usize, sink: &mut dyn FnMut(&[f32]) -> anyhow::Result<()>) -> anyhow::Result<()> {
        use audioadapter_buffers::direct::InterleavedSlice;
        use rubato::Resampler;
        let indexing = partial.map(|p| rubato::Indexing { input_offset: 0, output_offset: 0, partial_len: Some(p), active_channels_mask: None });
        let input = InterleavedSlice::new(&self.input, 1, self.input.len()).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut output = InterleavedSlice::new_mut(&mut self.output, 1, self.chunk_out).map_err(|e| anyhow::anyhow!("{e}"))?;
        let r = self.resampler.as_mut().expect("resampler");
        let (_, written) = r.process_into_buffer(&input, &mut output, indexing.as_ref()).map_err(|e| anyhow::anyhow!("resample: {e}"))?;
        let start = self.raw_output_len;
        self.raw_output_len += written;
        let from = self.delay.saturating_sub(start).min(written);
        let to = end.saturating_sub(start).min(written);
        if from < to {
            sink(&self.output[from..to])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(n: usize) -> Vec<f32> {
        (0..n).map(|i| ((i as f32 * 0.013).sin() * 0.7 + (i as f32 * 0.0017).cos() * 0.2) * if i % 7 == 0 { -1.0 } else { 1.0 }).collect()
    }

    #[test]
    fn streaming_linear_matches_whole() {
        for (rate, n) in [(44_100, 100_003), (48_000, 77_777), (96_000, 150_000), (22_050, 33_333), (8_000, 12_345), (16_000, 1000), (44_100, 3), (44_100, 2), (44_100, 1), (8_000, 1)] {
            let x = signal(n);
            let whole = linear(&x, rate, 16_000);
            for chunk in [1usize, 7, 256, 4096, 65_536] {
                let mut s = Linear::new(rate, 16_000);
                let mut out = Vec::new();
                for c in x.chunks(chunk) {
                    s.push(c, &mut out);
                }
                s.finish(&mut out);
                let first_diff = out.iter().zip(&whole).position(|(a, b)| a.to_bits() != b.to_bits());
                assert_eq!(out.len(), whole.len(), "rate {rate} n {n} chunk {chunk}");
                assert!(first_diff.is_none(), "rate {rate} n {n} chunk {chunk}: first diff at {first_diff:?}: {:?} vs {:?}", first_diff.map(|i| out[i]), first_diff.map(|i| whole[i]));
            }
        }
    }

    #[test]
    fn bliss_resampler_length() {
        let x = signal(44_100 * 3 + 17);
        let mut r = ToBliss::new(44_100).unwrap();
        let mut got = 0usize;
        let mut sink = |s: &[f32]| -> anyhow::Result<()> {
            got += s.len();
            Ok(())
        };
        for c in x.chunks(1000) {
            r.push(c, &mut sink).unwrap();
        }
        r.finish(&mut sink).unwrap();
        assert_eq!(got, ((x.len() as f64) * 22_050.0 / 44_100.0).ceil() as usize);
    }
}
