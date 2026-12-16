//! MAEST (`discogs-maest-30s-pw-2`, MTG/Essentia, CC BY-NC-SA 4.0) for "sounds like": a
//! transformer over 30 s windows of the same mel bands EffNet uses, run with tract (CPU) or on
//! the graphics card (`vinile-gpu`). EffNet still gives styles and moods (no mood models exist
//! for MAEST); MAEST gives the similarity embedding.
//!
//! Input as Essentia's `TensorflowPredictMAEST`: the `TensorflowInputMusiCNN` bands, shifted and
//! scaled, in windows of 1876 frames every 1875. A track's embedding is the mean over its
//! windows of the 12th layer's class token and the average of its patch tokens, side by side
//! (1536 numbers): the best of the variants compared in docs/design.md, Analysis.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use tract_onnx::prelude::*;

use crate::mel::N_BANDS;

/// Bump when results change: every track gets its MAEST embedding again.
pub const VERSION: i64 = 1;
pub const MAEST_DIM: usize = 1536;
const TOKEN_DIM: usize = 768;
pub const FRAMES: usize = 1876;
const HOP: usize = 1875;
/// Essentia's normalisation for MAEST: `(x - 2.0676) / (2 · 1.2683)`.
const SHIFT: f32 = 2.067_556_9;
const SCALE: f32 = 1.0 / (2.0 * 1.268_292_8);

/// Floats in one window.
pub const WINDOW: usize = FRAMES * N_BANDS;

/// The mel bands (from [`crate::mel::MelFrontend`], `[frames][96]`) as MAEST windows, scaled.
/// A track shorter than one window is repeated to fill it.
pub fn windows(mel: &[f32]) -> (usize, Vec<f32>) {
    let mut m: Vec<f32> = mel.iter().map(|x| (x - SHIFT) * SCALE).collect();
    let frames = m.len() / N_BANDS;
    if frames == 0 {
        return (0, Vec::new());
    }
    m.truncate(frames * N_BANDS);
    while m.len() < WINDOW {
        let take = (WINDOW - m.len()).min(frames * N_BANDS);
        m.extend_from_within(..take);
    }
    let frames = m.len() / N_BANDS;
    let n = 1 + (frames - FRAMES) / HOP;
    let mut out = Vec::with_capacity(n * WINDOW);
    for w in 0..n {
        out.extend_from_slice(&m[w * HOP * N_BANDS..w * HOP * N_BANDS + WINDOW]);
    }
    (n, out)
}

/// The mean of per-window embeddings (`[n][1536]`): the track's embedding.
pub fn mean(n: usize, per_window: &[f32]) -> Vec<f32> {
    let mut m = vec![0f32; MAEST_DIM];
    for w in per_window.as_chunks::<MAEST_DIM>().0.iter().take(n) {
        m.iter_mut().zip(w).for_each(|(a, x)| *a += x / n as f32);
    }
    m
}

/// MAEST on the processor: about 3.7 s per window on one thread, and 0.35 GB for the model plus
/// about 0.25 GB per thread running it.
pub struct Maest {
    plan: Arc<TypedRunnableModel>,
}

impl Maest {
    pub fn load(path: &Path) -> Result<Self> {
        let plan = tract_onnx::onnx()
            .model_for_path(path)
            .with_context(|| format!("loading {}", path.display()))?
            .with_input_fact(0, f32::fact([1, FRAMES, N_BANDS]).into())?
            .with_outputs_by_name(["layer_11_embeddings"])?
            .into_optimized()?
            .into_runnable()?;
        Ok(Maest { plan })
    }

    /// Each window's embedding (`[n][1536]`), checking `cancel` between windows.
    pub fn run(&self, n: usize, windows: &[f32], cancel: &dyn Fn() -> bool) -> Result<Vec<f32>> {
        let mut out = Vec::with_capacity(n * MAEST_DIM);
        for w in windows.as_chunks::<WINDOW>().0.iter().take(n) {
            if cancel() {
                return Err(crate::Cancelled.into());
            }
            let t = self.plan.run(tvec!(Tensor::from_shape(&[1, FRAMES, N_BANDS], w.as_slice())?.into()))?;
            let v = t[0].try_as_plain_ram()?;
            let v = v.as_slice::<f32>()?;
            let tokens = v.len() / TOKEN_DIM;
            if tokens < 3 {
                bail!("MAEST gave {tokens} tokens");
            }
            // Class token, then the average of the patch tokens (after the distillation token).
            out.extend_from_slice(&v[..TOKEN_DIM]);
            let mut avg = vec![0f32; TOKEN_DIM];
            for t in v[2 * TOKEN_DIM..].as_chunks::<TOKEN_DIM>().0 {
                avg.iter_mut().zip(t).for_each(|(a, x)| *a += x);
            }
            out.extend(avg.iter().map(|a| a / (tokens - 2) as f32));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cover_the_track() {
        // 70 s of bands: two whole windows (the rest is dropped, as Essentia does).
        let frames = 70 * 16_000 / 256;
        let mel: Vec<f32> = (0..frames * N_BANDS).map(|i| (i / N_BANDS) as f32).collect();
        let (n, w) = windows(&mel);
        assert_eq!(n, 2);
        assert_eq!(w.len(), 2 * WINDOW);
        // The second window starts 1875 frames in.
        assert_eq!(w[WINDOW], (1875.0 - SHIFT) * SCALE);
    }

    #[test]
    fn a_short_track_is_repeated() {
        let frames = 500;
        let mel: Vec<f32> = (0..frames * N_BANDS).map(|i| (i / N_BANDS) as f32).collect();
        let (n, w) = windows(&mel);
        assert_eq!(n, 1);
        assert_eq!(w[500 * N_BANDS], w[0]);
        assert_eq!(windows(&[]).0, 0);
    }

    #[test]
    fn mean_over_windows() {
        let per: Vec<f32> = (0..2 * MAEST_DIM).map(|i| if i < MAEST_DIM { 1.0 } else { 3.0 }).collect();
        assert!(mean(2, &per).iter().all(|x| (x - 2.0).abs() < 1e-6));
    }
}
