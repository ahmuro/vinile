//! MAEST on the graphics card against the processor, on real files: per-track embeddings, the
//! start-up check, and timings. Files are only read.
//!
//! Usage: VINILE_GPU_HELPER=target/release/vinile-gpu maest_check <models_dir> <file>...
use std::path::{Path, PathBuf};
use std::time::Instant;

use vinile_analysis::effnet::cosine;
use vinile_analysis::gpu::{Gpu, maest_test_windows};
use vinile_analysis::{Analyzer, models};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(&args[0]);
    let analyzer = Analyzer::load(&dir)?;
    let helper = std::env::var("VINILE_GPU_HELPER")?;
    let cache = std::env::temp_dir().join("vinile-gpu-example");
    let t = Instant::now();
    let gpu = Gpu::start(Path::new(&helper), &dir.join(models::EFFNET), Some(&dir.join(models::MAEST.file)), &cache).map_err(|e| anyhow::anyhow!("{e}"))?;
    println!("helper up in {:.1} s: {} (MAEST {} at a time)", t.elapsed().as_secs_f64(), gpu.hello().name, gpu.hello().maest);

    let w = maest_test_windows();
    let t = Instant::now();
    let reference = analyzer.maest_cpu()?.run(w.len() / vinile_analysis::maest::WINDOW, &w, &|| false)?;
    println!("processor reference for the check in {:.1} s (model load included)", t.elapsed().as_secs_f64());
    gpu.check_maest(&reference).map_err(|e| anyhow::anyhow!("{e}"))?;

    for f in &args[1..] {
        let p = Path::new(f);
        let t = Instant::now();
        let g = analyzer.analyze_maest(p, &|| false, Some(&gpu))?;
        let tg = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let c = analyzer.analyze_maest(p, &|| false, None)?;
        let tc = t.elapsed().as_secs_f64();
        let (cls, avg) = (cosine(&g.embedding[..768], &c.embedding[..768]), cosine(&g.embedding[768..], &c.embedding[768..]));
        let d = g.embedding.iter().zip(&c.embedding).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        println!(
            "{:<50} {:>5.0} s audio: card {tg:5.2} s, processor {tc:6.1} s; cosine class {cls:.6} average {avg:.6}, max |d| {d:.5}",
            p.file_name().unwrap_or_default().to_string_lossy(),
            g.seconds
        );
    }
    Ok(())
}
