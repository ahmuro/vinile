//! MAEST (Discogs, 30 s) embeddings for a list of files, to compare with Discogs-EffNet on
//! similarity (docs/design.md, Analysis). Input as Essentia's `TensorflowPredictMAEST`: the
//! `TensorflowInputMusiCNN` mel bands (our front end), shifted by -2.0676 and scaled by
//! 1 / (2 · 1.2683), in 1876-frame patches every 1875 frames (30 s).
//!
//! Usage: maest <model.onnx> <out_dir> <list.tsv> [threads] [max_patches]
//! Each list line is `<id>\t<path>`; writes `<out_dir>/<id>.maest.f32`: for each patch in order,
//! layer 7 CLS, DIST and average of the signal tokens, layer 12 CLS and average (768 each), then
//! the 400 style activations; little-endian f32. Files are only read.
//! `max_patches` (default all) takes that many patches spread over the track.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result};
use vinile_analysis::mel::{self, MelFrontend, N_BANDS};
use vinile_analysis::{pipeline::MAX_SECONDS, resample};
use vinile_playback::decode::{Decoder, DecoderOptions, PcmFormat};
use tract_onnx::prelude::*;

const FRAMES: usize = 1876;
const HOP: usize = 1875;
const MEAN: f32 = 2.067_556_9;
const STD: f32 = 1.268_292_8;
const DIM: usize = 768;
const OUT_LEN: usize = 5 * DIM + 400;

type Plan = Arc<TypedRunnableModel>;

fn load(path: &Path, full: bool) -> Result<Plan> {
    let outputs: &[&str] = if full { &["layer_06_embeddings", "layer_11_embeddings", "activations"] } else { &["layer_06_embeddings"] };
    tract_onnx::onnx()
        .model_for_path(path)
        .with_context(|| format!("loading {}", path.display()))?
        .with_input_fact(0, f32::fact([1, FRAMES, N_BANDS]).into())?
        .with_outputs_by_name(outputs)?
        .into_optimized()?
        .into_runnable()
}

fn audio_16k(path: &Path) -> Result<Vec<f32>> {
    let mut dec = Decoder::open(path, DecoderOptions::default())?;
    let spec = dec.info().spec;
    let max = (MAX_SECONDS * spec.rate as f64) as usize * spec.channels as usize;
    let (mut bytes, mut samples) = (Vec::new(), Vec::<f32>::new());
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

/// Normalised 30 s patches (a short track is repeated to fill one), at most `max` spread evenly.
fn patches(mel: &[f32], max: usize) -> Vec<Vec<f32>> {
    let mut m: Vec<f32> = mel.iter().map(|x| (x - MEAN) / (2.0 * STD)).collect();
    let frames = m.len() / N_BANDS;
    if frames == 0 {
        return Vec::new();
    }
    while m.len() < FRAMES * N_BANDS {
        let take = (FRAMES * N_BANDS - m.len()).min(frames * N_BANDS);
        m.extend_from_within(..take);
    }
    let frames = m.len() / N_BANDS;
    let n = 1 + (frames - FRAMES) / HOP;
    let pick: Vec<usize> = if n <= max { (0..n).collect() } else { (0..max).map(|i| (2 * i + 1) * n / (2 * max)).collect() };
    pick.into_iter().map(|p| m[p * HOP * N_BANDS..(p * HOP + FRAMES) * N_BANDS].to_vec()).collect()
}

fn tokens(t: &TValue) -> Result<(Vec<f32>, Vec<f32>, Vec<f32>)> {
    let v = t.try_as_plain_ram()?;
    let v = v.as_slice::<f32>()?;
    let n = v.len() / DIM;
    let mut avg = vec![0f32; DIM];
    for k in 2..n {
        avg.iter_mut().zip(&v[k * DIM..(k + 1) * DIM]).for_each(|(a, x)| *a += x / (n - 2) as f32);
    }
    Ok((v[..DIM].to_vec(), v[DIM..2 * DIM].to_vec(), avg))
}

/// One vector per patch, one after the other.
fn run(plan: &Plan, full: bool, ps: &[Vec<f32>]) -> Result<Vec<f32>> {
    let mut all = Vec::with_capacity(ps.len() * OUT_LEN);
    for p in ps {
        let out = plan.run(tvec!(Tensor::from_shape(&[1, FRAMES, N_BANDS], p)?.into()))?;
        let (c7, d7, a7) = tokens(&out[0])?;
        let mut v = [c7, d7, a7].concat();
        if full {
            let (c12, _, a12) = tokens(&out[1])?;
            let act = out[2].try_as_plain_ram()?;
            v.extend(c12);
            v.extend(a12);
            v.extend_from_slice(act.as_slice::<f32>()?);
        }
        all.extend(v);
    }
    Ok(all)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let model = PathBuf::from(&args[0]);
    let out = PathBuf::from(&args[1]);
    let threads: usize = args.get(3).and_then(|t| t.parse().ok()).unwrap_or(6);
    let max: usize = args.get(4).and_then(|t| t.parse().ok()).unwrap_or(usize::MAX);
    let fe = MelFrontend::new();
    if args[2] == "--time" {
        // Timing on one 30 s patch: up to layer 7 only, and the whole network.
        let a = audio_16k(Path::new(&args[1]))?;
        let ps = patches(&fe.compute(&a), 1);
        for full in [false, true] {
            let t = Instant::now();
            let plan = load(&model, full)?;
            let load_s = t.elapsed().as_secs_f64();
            let _ = run(&plan, full, &ps)?;
            let t = Instant::now();
            for _ in 0..3 {
                run(&plan, full, &ps)?;
            }
            println!("{}: loaded in {load_s:.1} s, {:.2} s per 30 s patch on one thread", if full { "whole network" } else { "to layer 7" }, t.elapsed().as_secs_f64() / 3.0);
        }
        return Ok(());
    }
    let list: Vec<(String, PathBuf)> =
        std::fs::read_to_string(&args[2])?.lines().filter_map(|l| l.split_once('\t')).map(|(id, p)| (id.to_string(), PathBuf::from(p))).collect();
    std::fs::create_dir_all(&out)?;
    let plan = load(&model, true)?;
    let next = AtomicUsize::new(0);
    let patches_done = AtomicUsize::new(0);
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((id, path)) = list.get(i) else { break };
                    let file = out.join(format!("{id}.maest.f32"));
                    if file.exists() {
                        continue;
                    }
                    let r = (|| -> Result<()> {
                        let ps = patches(&fe.compute(&audio_16k(path)?), max);
                        anyhow::ensure!(!ps.is_empty(), "no audio");
                        let v = run(&plan, true, &ps)?;
                        patches_done.fetch_add(ps.len(), Ordering::Relaxed);
                        std::fs::write(&file, v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>())?;
                        Ok(())
                    })();
                    if let Err(e) = r {
                        eprintln!("{}: {e:#}", path.display());
                    }
                    if i.is_multiple_of(25) {
                        eprintln!("{i}/{} after {:.0} s, {} patches", list.len(), t0.elapsed().as_secs_f64(), patches_done.load(Ordering::Relaxed));
                    }
                }
            });
        }
    });
    eprintln!("done: {} files, {} patches in {:.0} s", list.len(), patches_done.load(Ordering::Relaxed), t0.elapsed().as_secs_f64());
    Ok(())
}
