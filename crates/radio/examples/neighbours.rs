//! Each track's nearest neighbours by the index, to compare with an offline evaluation.
//!
//! Usage: neighbours <vectors.bin> <out.bin> [k]. Input: n (u32), dim (u32), then n × (id i64,
//! dim × f32), little-endian. Output: per track, its id then the k neighbour ids (i64).
use vinile_radio::{Features, Index};

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let k: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(10);
    let b = std::fs::read(&args[0])?;
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
    let (n, dim) = (u32_at(0), u32_at(4));
    let mut ids = Vec::with_capacity(n);
    let mut vecs = Vec::with_capacity(n);
    let mut at = 8;
    for _ in 0..n {
        ids.push(i64::from_le_bytes(b[at..at + 8].try_into().unwrap()));
        vecs.push(b[at + 8..at + 8 + dim * 4].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect::<Vec<f32>>());
        at += 8 + dim * 4;
    }
    let moods = [0.5f32; 8];
    let feats: Vec<Features> = (0..n).map(|i| Features { id: ids[i], embedding: &vecs[i], maest: None, moods: &moods, bliss: None }).collect();
    let t = std::time::Instant::now();
    let ix = Index::build(&feats, false);
    eprintln!("index of {n} × {dim} built in {} ms", t.elapsed().as_millis());
    let t = std::time::Instant::now();
    let mut out = Vec::new();
    for id in &ids {
        out.extend(id.to_le_bytes());
        for (t, _) in ix.similar(*id, k, |_| false) {
            out.extend(t.to_le_bytes());
        }
    }
    eprintln!("{n} queries in {} ms", t.elapsed().as_millis());
    std::fs::write(&args[1], out)
}
