//! Where analysis time goes, stage by stage, on one thread (for the GPU question, M5).
//!
//! Usage: profile <models_dir> <audio files...>
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Result;
use vinile_analysis::effnet::{EffNet, Head};
use vinile_analysis::mel::{self, MelFrontend};
use vinile_analysis::resample::{self, ToBliss};
use vinile_playback::decode::{Decoder, DecoderOptions, PcmFormat};

const HEADS: [(&str, usize); 8] = [
    ("mood_happy-discogs-effnet-1.onnx", 0),
    ("mood_sad-discogs-effnet-1.onnx", 1),
    ("mood_relaxed-discogs-effnet-1.onnx", 1),
    ("mood_aggressive-discogs-effnet-1.onnx", 0),
    ("mood_party-discogs-effnet-1.onnx", 1),
    ("danceability-discogs-effnet-1.onnx", 0),
    ("mood_acoustic-discogs-effnet-1.onnx", 0),
    ("mood_electronic-discogs-effnet-1.onnx", 0),
];

fn decode(path: &Path) -> Result<(Vec<f32>, u32, usize)> {
    let mut dec = Decoder::open(path, DecoderOptions::default())?;
    let spec = dec.info().spec;
    let mut bytes = Vec::new();
    let mut out = Vec::new();
    loop {
        bytes.clear();
        if dec.next_block(&mut bytes)?.is_none() {
            break;
        }
        match spec.format {
            PcmFormat::S16 => out.extend(bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)),
            PcmFormat::S32 => out.extend(bytes.as_chunks::<4>().0.iter().map(|b| i32::from_le_bytes(*b) as f32 / 2147483648.0)),
            PcmFormat::F32 => out.extend(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b))),
        }
    }
    Ok((out, spec.rate, spec.channels as usize))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(&args[0]);
    let effnet = EffNet::load(&dir.join("discogs-effnet-bsdynamic-1.onnx"), 16)?;
    let heads: Vec<Head> = HEADS.iter().map(|(f, p)| Head::load(&dir.join(f), 64, *p)).collect::<Result<_>>()?;
    let fe = MelFrontend::new();
    let names = ["decode", "resample 16k", "mel + patches", "EffNet", "8 heads", "bliss (resample + features)"];
    let mut total = [0f64; 6];
    let mut audio_secs = 0.0;
    for f in &args[1..] {
        let mut t = [0f64; 6];
        let s = Instant::now();
        let (pcm, rate, ch) = decode(Path::new(f))?;
        t[0] = s.elapsed().as_secs_f64();
        let s = Instant::now();
        let mono = resample::downmix(&pcm, ch);
        let a16 = resample::linear(&mono, rate, mel::SAMPLE_RATE as u32);
        t[1] = s.elapsed().as_secs_f64();
        let s = Instant::now();
        let (n, patches) = mel::patches(&fe.compute(&a16));
        t[2] = s.elapsed().as_secs_f64();
        let s = Instant::now();
        let out = effnet.run(n, &patches)?;
        t[3] = s.elapsed().as_secs_f64();
        let s = Instant::now();
        for h in &heads {
            h.predict_mean(&out.embeddings)?;
        }
        t[4] = s.elapsed().as_secs_f64();
        let s = Instant::now();
        let gain = if ch == 2 { std::f32::consts::SQRT_2 } else { 1.0 };
        let scaled: Vec<f32> = mono.iter().map(|x| x * gain).collect();
        let mut bliss = bliss_audio::Analyzer::new().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut tb = ToBliss::new(rate)?;
        tb.push(&scaled, &mut |x| bliss.push(x).map_err(|e| anyhow::anyhow!("{e}")))?;
        tb.finish(&mut |x| bliss.push(x).map_err(|e| anyhow::anyhow!("{e}")))?;
        let _ = bliss.finish();
        t[5] = s.elapsed().as_secs_f64();
        let secs = mono.len() as f64 / rate as f64;
        audio_secs += secs;
        for i in 0..6 {
            total[i] += t[i];
        }
        eprintln!("{:>5.0} s audio, {n} patches: {}", secs, t.iter().map(|x| format!("{x:.2}")).collect::<Vec<_>>().join(" / "));
    }
    let sum: f64 = total.iter().sum();
    println!("{} files, {:.0} s of audio, {:.2} s per track on one thread:", args.len() - 1, audio_secs, sum / (args.len() - 1) as f64);
    for (n, t) in names.iter().zip(total) {
        println!("  {n:<30} {:>6.2} s  {:>5.1}%", t / (args.len() - 1) as f64, 100.0 * t / sum);
    }
    Ok(())
}
