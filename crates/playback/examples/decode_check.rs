//! Decode every file given on the command line from start to end and report:
//! format, bit depth, rate, trimmed frames, decoded vs expected length, FLAC MD5 verification.
use std::path::PathBuf;
use std::time::Instant;

use vinile_playback::decode::{Decoder, DecoderOptions};

fn main() -> anyhow::Result<()> {
    let files: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let mut failures = 0;
    for path in &files {
        let t0 = Instant::now();
        let mut dec = Decoder::open(path, DecoderOptions { verify: true, ..Default::default() })?;
        let info = dec.info().clone();
        let mut buf = Vec::with_capacity(1 << 16);
        let mut frames = 0u64;
        while let Some(n) = dec.next_block(&mut buf)? {
            frames += n as u64;
            buf.clear();
        }
        let verify = dec.finish();
        let expected = info.total_frames;
        let len_ok = expected.map(|e| e == frames);
        if verify == Some(false) || len_ok == Some(false) {
            failures += 1;
        }
        println!(
            "{:<6} {:>2}bit {:>6}Hz {:?} trim={}/{} frames={} expected={:?} len_ok={:?} md5={:?} {:.0}ms  {}",
            info.codec,
            info.bits_per_sample.map(|b| b.to_string()).unwrap_or("-".into()),
            info.spec.rate,
            info.spec.format,
            info.trim_start,
            info.trim_end,
            frames,
            expected,
            len_ok,
            verify,
            t0.elapsed().as_secs_f64() * 1000.0,
            path.file_name().unwrap().to_string_lossy()
        );
    }
    println!("{} files, {} failures", files.len(), failures);
    Ok(())
}
