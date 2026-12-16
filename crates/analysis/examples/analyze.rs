//! Run the app's analysis pipeline on files and compare with the Essentia reference data.
//!
//! Usage: analyze <models_dir> <reference_dir> <audio files...>
//! With `VINILE_GPU_HELPER=<path to vinile-gpu>`, the network runs on the graphics card.
use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use vinile_analysis::effnet::cosine;
use vinile_analysis::{Analyzer, EMBEDDING_DIM, Mood};

fn read_f32(p: &std::path::Path) -> Vec<f32> {
    std::fs::read(p).unwrap().as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = Analyzer::load(&PathBuf::from(&args[0]))?;
    let gpu = match std::env::var_os("VINILE_GPU_HELPER") {
        Some(h) => {
            let cache = std::env::temp_dir().join("vinile-gpu-example");
            let g = vinile_analysis::gpu::Gpu::start(h.as_ref(), &PathBuf::from(&args[0]).join(vinile_analysis::models::EFFNET), None, &cache)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let rate = g.check(a.effnet(), 1).map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("graphics card: {} ({:.0} patches/s)", g.hello().name, rate);
            Some(g)
        }
        None => None,
    };
    let refdir = PathBuf::from(&args[1]);
    let (mut worst_cos, mut worst_mood, mut total) = (1f32, 0f32, 0f64);
    let mut no_bliss = 0;
    for f in &args[2..] {
        let path = PathBuf::from(f);
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        let t = Instant::now();
        let r = a.analyze(&path, &|| false, gpu.as_ref())?;
        let secs = t.elapsed().as_secs_f64();
        total += secs;
        let d = refdir.join(&stem);
        let emb = read_f32(&d.join("emb_tf.f32"));
        let k = emb.len() / EMBEDDING_DIM;
        let mean: Vec<f32> = (0..EMBEDDING_DIM).map(|j| (0..k).map(|i| emb[i * EMBEDDING_DIM + j]).sum::<f32>() / k as f32).collect();
        let cos = cosine(&r.embedding, &mean);
        let moods: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join("moods_tf.json"))?)?;
        // The reference took the first output of every head.
        let refs = |m: Mood| -> f32 {
            let (key, first_is_mood) = match m {
                Mood::Happy => ("mood_happy", true),
                Mood::Sad => ("mood_sad", false),
                Mood::Relaxed => ("mood_relaxed", false),
                Mood::Aggressive => ("mood_aggressive", true),
                Mood::Party => ("mood_party", false),
                Mood::Danceable => ("danceability", true),
                Mood::Acoustic => ("mood_acoustic", true),
                Mood::Electronic => ("mood_electronic", true),
            };
            let v = moods[key].as_f64().unwrap() as f32;
            if first_is_mood { v } else { 1.0 - v }
        };
        let md = Mood::ALL.iter().map(|&m| (r.moods[m.ix()] - refs(m)).abs()).fold(0f32, f32::max);
        worst_cos = worst_cos.min(cos);
        worst_mood = worst_mood.max(md);
        no_bliss += usize::from(r.bliss.is_none());
        let top: Vec<String> = Mood::ALL.iter().filter(|m| r.moods[m.ix()] >= 0.5).map(|m| m.name().to_string()).collect();
        let bpm = r.bliss.as_ref().map(|b| (b[0] + 1.0) / 2.0 * 206.0).unwrap_or(0.0);
        println!("{:<44} cos {cos:.5} moods max|Δ| {md:.4}  {:>5.1}s  bpm≈{bpm:>3.0}  {}", stem.chars().take(44).collect::<String>(), secs, top.join(" "));
    }
    println!("\nWORST track cos {worst_cos:.5} · mood max|Δ| {worst_mood:.4} · no bliss: {no_bliss} · {:.2}s per track", total / (args.len() - 2) as f64);
    Ok(())
}
