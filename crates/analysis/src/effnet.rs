//! Discogs-EffNet (MTG/Essentia, CC BY-NC-SA 4.0) inference with tract (pure Rust, CPU).
//!
//! The backbone maps mel patches `[n, 128, 96]` to 400 Discogs style activations and a 1280-d
//! embedding per patch. The mood/classifier heads map each 1280-d patch embedding to a 2-class
//! softmax; Essentia averages the per-patch predictions, and so do we.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use tract_onnx::prelude::*;

use crate::mel::{N_BANDS, PATCH_FRAMES};

pub const EMBEDDING_DIM: usize = 1280;
pub const STYLE_DIM: usize = 400;

type Plan = Arc<TypedRunnableModel>;

pub struct EffNet {
    plan: Plan,
    batch: usize,
}

/// Per-patch model outputs, row-major.
pub struct EffNetOutput {
    pub patches: usize,
    pub embeddings: Vec<f32>, // [patches][1280]
    pub styles: Vec<f32>,     // [patches][400]
}

impl EffNetOutput {
    /// Mean over patches.
    pub fn mean_embedding(&self) -> Vec<f32> {
        mean_rows(&self.embeddings, EMBEDDING_DIM)
    }
    pub fn mean_styles(&self) -> Vec<f32> {
        mean_rows(&self.styles, STYLE_DIM)
    }
}

impl EffNet {
    /// Load `discogs-effnet-bsdynamic-1.onnx`, specialised for a fixed batch size.
    pub fn load(path: &Path, batch: usize) -> Result<Self> {
        Ok(EffNet { plan: load_fixed_batch(path, batch)?, batch })
    }

    /// Run all patches (`[n][128][96]` row-major) through the backbone.
    pub fn run(&self, n: usize, patches: &[f32]) -> Result<EffNetOutput> {
        let patch_len = PATCH_FRAMES * N_BANDS;
        let mut embeddings = Vec::with_capacity(n * EMBEDDING_DIM);
        let mut styles = Vec::with_capacity(n * STYLE_DIM);
        let mut buf = vec![0f32; self.batch * patch_len];
        let mut done = 0;
        while done < n {
            let take = (n - done).min(self.batch);
            buf[..take * patch_len].copy_from_slice(&patches[done * patch_len..(done + take) * patch_len]);
            buf[take * patch_len..].fill(0.0); // pad the last batch, outputs dropped below
            let input = Tensor::from_shape(&[self.batch, PATCH_FRAMES, N_BANDS], &buf)?;
            let out = self.plan.run(tvec!(input.into()))?;
            // Outputs: 0 = activations [b, 400], 1 = embeddings [b, 1280].
            let (act_v, emb_v) = (out[0].try_as_plain_ram()?, out[1].try_as_plain_ram()?);
            let act = act_v.as_slice::<f32>()?;
            let emb = emb_v.as_slice::<f32>()?;
            styles.extend_from_slice(&act[..take * STYLE_DIM]);
            embeddings.extend_from_slice(&emb[..take * EMBEDDING_DIM]);
            done += take;
        }
        Ok(EffNetOutput { patches: n, embeddings, styles })
    }
}

/// A 2-class softmax head over 1280-d EffNet embeddings (`mood_happy-discogs-effnet-1.onnx`, …).
pub struct Head {
    plan: Plan,
    batch: usize,
    /// Which of the two outputs is the mood itself: the heads don't agree on the order
    /// (`["happy", "non_happy"]` but `["non_sad", "sad"]`).
    positive: usize,
}

impl Head {
    pub fn load(path: &Path, batch: usize, positive: usize) -> Result<Self> {
        Ok(Head { plan: load_fixed_batch(path, batch)?, batch, positive })
    }

    /// Mean probability of the positive class over all patch embeddings.
    pub fn predict_mean(&self, embeddings: &[f32]) -> Result<f32> {
        let n = embeddings.len() / EMBEDDING_DIM;
        let mut buf = vec![0f32; self.batch * EMBEDDING_DIM];
        let (mut sum, mut done) = (0f64, 0);
        while done < n {
            let take = (n - done).min(self.batch);
            buf[..take * EMBEDDING_DIM]
                .copy_from_slice(&embeddings[done * EMBEDDING_DIM..(done + take) * EMBEDDING_DIM]);
            buf[take * EMBEDDING_DIM..].fill(0.0);
            let input = Tensor::from_shape(&[self.batch, EMBEDDING_DIM], &buf)?;
            let out = self.plan.run(tvec!(input.into()))?;
            let p_v = out[0].try_as_plain_ram()?;
            let p = p_v.as_slice::<f32>()?;
            sum += (0..take).map(|i| p[i * 2 + self.positive] as f64).sum::<f64>();
            done += take;
        }
        Ok(if n == 0 { 0.0 } else { (sum / n as f64) as f32 })
    }
}

/// Load an ONNX model whose batch dimension is symbolic and pin it to `batch`, so tract can
/// fully optimise the graph for that shape.
fn load_fixed_batch(path: &Path, batch: usize) -> Result<Plan> {
    let model = tract_onnx::onnx()
        .model_for_path(path)
        .with_context(|| format!("loading {}", path.display()))?
        .into_typed()?;
    let mut subs = std::collections::HashMap::new();
    for d in model.input_fact(0)?.shape.iter() {
        for s in d.symbols() {
            subs.insert(s, TDim::Val(batch as i64));
        }
    }
    model.set_symbols(&subs)?.into_optimized()?.into_runnable()
}

fn mean_rows(rows: &[f32], dim: usize) -> Vec<f32> {
    let n = rows.len() / dim;
    let mut m = vec![0f64; dim];
    for r in rows.chunks_exact(dim) {
        for (a, b) in m.iter_mut().zip(r) {
            *a += *b as f64;
        }
    }
    m.into_iter().map(|v| (v / n.max(1) as f64) as f32).collect()
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut d, mut na, mut nb) = (0f64, 0f64, 0f64);
    for (x, y) in a.iter().zip(b) {
        d += *x as f64 * *y as f64;
        na += *x as f64 * *x as f64;
        nb += *y as f64 * *y as f64;
    }
    (d / (na.sqrt() * nb.sqrt()).max(1e-12)) as f32
}
