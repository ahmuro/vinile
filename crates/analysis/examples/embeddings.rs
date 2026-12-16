//! Compute the Discogs-EffNet track- and artist-similarity embeddings (the "track" and "multi"
//! models) for a list of files, for comparison with the base model's embedding (docs/design.md, Analysis).
//!
//! Usage: embeddings <models_dir> <out_dir> <list.tsv> [threads]
//! Each list line is `<id>\t<path>`; writes `<out_dir>/<id>.track.f32` (512-d) and
//! `<id>.multi.f32` (1280-d): the mean over patches, little-endian f32. (The ONNX releases of
//! these models have only the embedding output.)
//! Files are only read.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result};
use vinile_analysis::mel::{self, MelFrontend, N_BANDS, PATCH_FRAMES};
use vinile_analysis::{pipeline::MAX_SECONDS, resample};
use vinile_playback::decode::{Decoder, DecoderOptions, PcmFormat};
use tract_onnx::prelude::*;

const BATCH: usize = 64;
type Plan = Arc<TypedRunnableModel>;

fn load(path: &Path) -> Result<Plan> {
    tract_onnx::onnx()
        .model_for_path(path)
        .with_context(|| format!("loading {}", path.display()))?
        .into_optimized()?
        .into_runnable()
}

/// 16 kHz mono, at most MAX_SECONDS (as the app analyses it).
fn audio_16k(path: &Path) -> Result<Vec<f32>> {
    let mut dec = Decoder::open(path, DecoderOptions::default())?;
    let spec = dec.info().spec;
    let max = (MAX_SECONDS * spec.rate as f64) as usize * spec.channels as usize;
    let mut bytes = Vec::new();
    let mut samples: Vec<f32> = Vec::new();
    loop {
        bytes.clear();
        match dec.next_block(&mut bytes) {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e) if samples.len() > 30 * spec.rate as usize * spec.channels as usize => {
                eprintln!("{}: stopped early: {e}", path.display());
                break;
            }
            Err(e) => return Err(e.into()),
        }
        match spec.format {
            PcmFormat::S16 => samples.extend(bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)),
            PcmFormat::S32 => samples.extend(bytes.as_chunks::<4>().0.iter().map(|b| i32::from_le_bytes(*b) as f32 / 2147483648.0)),
            PcmFormat::F32 => samples.extend(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b))),
        }
        if samples.len() >= max {
            samples.truncate(max);
            break;
        }
    }
    let mono = resample::downmix(&samples, spec.channels as usize);
    Ok(resample::linear(&mono, spec.rate, mel::SAMPLE_RATE as u32))
}

/// Mean over patches of the model's only output.
fn run(plan: &Plan, n: usize, patches: &[f32]) -> Result<Vec<f32>> {
    let patch_len = PATCH_FRAMES * N_BANDS;
    let mut sum: Vec<f64> = Vec::new();
    let mut buf = vec![0f32; BATCH * patch_len];
    let mut done = 0;
    while done < n {
        let take = (n - done).min(BATCH);
        buf[..take * patch_len].copy_from_slice(&patches[done * patch_len..(done + take) * patch_len]);
        buf[take * patch_len..].fill(0.0);
        let out = plan.run(tvec!(Tensor::from_shape(&[BATCH, PATCH_FRAMES, N_BANDS], &buf)?.into()))?;
        let v = out[0].try_as_plain_ram()?;
        let v = v.as_slice::<f32>()?;
        let dim = v.len() / BATCH;
        sum.resize(dim, 0.0);
        for i in 0..take {
            sum.iter_mut().zip(&v[i * dim..(i + 1) * dim]).for_each(|(s, x)| *s += *x as f64);
        }
        done += take;
    }
    Ok(sum.into_iter().map(|x| (x / n as f64) as f32).collect())
}

fn write(path: &Path, v: &[f32]) -> Result<()> {
    let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    std::fs::write(path, bytes)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let models = PathBuf::from(&args[0]);
    let out = PathBuf::from(&args[1]);
    let list: Vec<(String, PathBuf)> = std::fs::read_to_string(&args[2])?
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, p)| (id.to_string(), PathBuf::from(p)))
        .collect();
    let threads: usize = args.get(3).and_then(|t| t.parse().ok()).unwrap_or(6);
    std::fs::create_dir_all(&out)?;
    let track = load(&models.join("discogs_track_embeddings-effnet-bs64-1.onnx"))?;
    let multi = load(&models.join("discogs_multi_embeddings-effnet-bs64-1.onnx"))?;
    let fe = MelFrontend::new();
    let next = AtomicUsize::new(0);
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((id, path)) = list.get(i) else { break };
                    if out.join(format!("{id}.multi.f32")).exists() {
                        continue;
                    }
                    let r = (|| -> Result<()> {
                        let a = audio_16k(path)?;
                        let (n, patches) = mel::patches(&fe.compute(&a));
                        anyhow::ensure!(n > 0, "too short");
                        write(&out.join(format!("{id}.track.f32")), &run(&track, n, &patches)?)?;
                        write(&out.join(format!("{id}.multi.f32")), &run(&multi, n, &patches)?)?;
                        Ok(())
                    })();
                    if let Err(e) = r {
                        eprintln!("{}: {e:#}", path.display());
                    }
                    if i.is_multiple_of(50) {
                        eprintln!("{i}/{} after {:.0} s", list.len(), t0.elapsed().as_secs_f64());
                    }
                }
            });
        }
    });
    eprintln!("done: {} files in {:.0} s", list.len(), t0.elapsed().as_secs_f64());
    Ok(())
}
