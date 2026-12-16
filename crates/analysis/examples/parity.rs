//! Compare the Rust analysis pipeline with Essentia reference data (tools/effnet_reference.py).
//!
//! Usage: parity <models_dir> <reference_dir> <audio files...> [--batch N]
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Result;
use vinile_analysis::effnet::{EffNet, Head, cosine, EMBEDDING_DIM};
use vinile_analysis::{mel, resample};
use vinile_playback::decode::{Decoder, DecoderOptions, PcmFormat};

const HEADS: [&str; 8] = [
    "mood_happy", "mood_sad", "mood_relaxed", "mood_aggressive", "mood_party", "danceability",
    "mood_acoustic", "mood_electronic",
];

fn read_f32(p: &Path) -> Vec<f32> {
    std::fs::read(p)
        .unwrap()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// Decode a whole file to interleaved f32 (what Essentia's AudioLoader yields).
fn decode_f32(path: &Path) -> Result<(Vec<f32>, u32, usize)> {
    let mut dec = Decoder::open(path, DecoderOptions::default())?;
    let spec = dec.info().spec;
    let mut bytes = Vec::new();
    while dec.next_block(&mut bytes)?.is_some() {}
    let samples = match spec.format {
        PcmFormat::S16 => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
            .collect(),
        PcmFormat::S32 => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| i32::from_le_bytes(*b) as f32 / 2147483648.0)
            .collect(),
        PcmFormat::F32 => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect(),
    };
    Ok((samples, spec.rate, spec.channels as usize))
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut batch = 16;
    if let Some(i) = args.iter().position(|a| a == "--batch") {
        batch = args[i + 1].parse()?;
        args.drain(i..i + 2);
    }
    let models = PathBuf::from(&args[0]);
    let refdir = PathBuf::from(&args[1]);
    let files: Vec<PathBuf> = args[2..].iter().map(PathBuf::from).collect();

    let t = Instant::now();
    let effnet = EffNet::load(&models.join("discogs-effnet-bsdynamic-1.onnx"), batch)?;
    let heads: Vec<Head> = HEADS
        .iter()
        // Index 0 for all: the reference script also takes the first class.
        .map(|h| Head::load(&models.join(format!("{h}-discogs-effnet-1.onnx")), 64, 0))
        .collect::<Result<_>>()?;
    println!("models loaded in {:.2}s (batch {batch})", t.elapsed().as_secs_f64());
    let fe = mel::MelFrontend::new();

    let (mut worst_mel, mut worst_cos_b, mut worst_cos_c, mut worst_mood) = (0f32, 1f32, 1f32, 0f32);
    let mut total_secs = 0f64;
    let mut total_audio = 0f64;
    for path in &files {
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        let r = refdir.join(&stem);
        let ref_audio = read_f32(&r.join("audio16k.f32"));
        let ref_mel = read_f32(&r.join("mel.f32"));
        let ref_emb = read_f32(&r.join("emb_tf.f32"));
        let ref_moods: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(r.join("moods_tf.json"))?)?;

        // A) mel front end on the reference 16 kHz audio.
        let m = fe.compute(&ref_audio);
        let frames_ok = m.len() == ref_mel.len();
        let mel_max = m.iter().zip(&ref_mel).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        worst_mel = worst_mel.max(mel_max);

        // B) EffNet on patches from the reference mel → per-patch cosine vs TensorFlow.
        let (n, p) = mel::patches(&ref_mel);
        let out_b = effnet.run(n, &p)?;
        let nb = n.min(ref_emb.len() / EMBEDDING_DIM);
        let cos_b = (0..nb)
            .map(|i| {
                let s = i * EMBEDDING_DIM..(i + 1) * EMBEDDING_DIM;
                cosine(&out_b.embeddings[s.clone()], &ref_emb[s])
            })
            .fold(1f32, f32::min);
        worst_cos_b = worst_cos_b.min(cos_b);

        // C) full Rust pipeline from the audio file.
        let t0 = Instant::now();
        let (pcm, rate, ch) = decode_f32(path)?;
        let mono = resample::downmix(&pcm, ch);
        let a16 = resample::linear(&mono, rate, 16_000);
        let t_dec = t0.elapsed().as_secs_f64();
        let m_c = fe.compute(&a16);
        let (n_c, p_c) = mel::patches(&m_c);
        let t_mel = t0.elapsed().as_secs_f64() - t_dec;
        let out_c = effnet.run(n_c, &p_c)?;
        let t_net = t0.elapsed().as_secs_f64() - t_dec - t_mel;
        let moods: Vec<f32> =
            heads.iter().map(|h| h.predict_mean(&out_c.embeddings)).collect::<Result<_>>()?;
        let secs = t0.elapsed().as_secs_f64();
        total_secs += secs;
        total_audio += a16.len() as f64 / 16000.0;

        let ref_mean: Vec<f32> = {
            let k = ref_emb.len() / EMBEDDING_DIM;
            (0..EMBEDDING_DIM)
                .map(|d| (0..k).map(|i| ref_emb[i * EMBEDDING_DIM + d]).sum::<f32>() / k as f32)
                .collect()
        };
        let cos_c = cosine(&out_c.mean_embedding(), &ref_mean);
        worst_cos_c = worst_cos_c.min(cos_c);
        let audio_len_diff = a16.len() as i64 - ref_audio.len() as i64;
        let audio_max = a16.iter().zip(&ref_audio).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        let mood_diff = HEADS
            .iter()
            .zip(&moods)
            .map(|(h, v)| (ref_moods[*h].as_f64().unwrap() as f32 - v).abs())
            .fold(0f32, f32::max);
        worst_mood = worst_mood.max(mood_diff);

        println!(
            "{:<44} A mel frames_ok={} max|Δ|={:.1e}  B patch cos≥{:.6}  C audio Δlen={} max|Δ|={:.1e} track cos={:.5} moods max|Δ|={:.3}  [{:.2}s: dec {:.2} mel {:.2} net {:.2}]",
            stem.chars().take(44).collect::<String>(),
            frames_ok, mel_max, cos_b, audio_len_diff, audio_max, cos_c, mood_diff, secs, t_dec, t_mel, t_net
        );
    }
    println!(
        "\nWORST: mel max|Δ| {:.2e} · model patch cos {:.6} · full-pipeline track cos {:.5} · mood max|Δ| {:.3}",
        worst_mel, worst_cos_b, worst_cos_c, worst_mood
    );
    println!(
        "speed: {:.1}s for {:.1} min of audio ({:.2}s per track, single thread)",
        total_secs,
        total_audio / 60.0,
        total_secs / files.len() as f64
    );
    Ok(())
}
