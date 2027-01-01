//! The computer's end of a copy: `send <phone:port> <token> <list of files> [--conns N]
//! [--rate MB/s] [--repeat] [--minutes N]`. Reads the files, never writes to them. With `--minutes`, it goes on
//! for that long (starting over when the list ends) and connects again after a cut-off.

use std::io::{BufWriter, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use vinile_mobile::wire;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |n: &str| a.iter().position(|x| x == n).and_then(|i| a.get(i + 1)).map(|v| v.parse::<f64>().unwrap());
    let (addr, token) = (a[0].clone(), wire::token(&a[1]));
    let files: Vec<PathBuf> = std::fs::read_to_string(&a[2])?.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect();
    let conns = opt("--conns").unwrap_or(1.0) as usize;
    let rate = opt("--rate").map(|r| r * 1e6);
    let until = opt("--minutes").map(|m| Duration::from_secs_f64(m * 60.0));
    // Into the page cache first, so that the disk isn't what gets measured.
    if until.is_none() {
        let mut sink = vec![0; 1 << 20];
        for f in &files {
            let mut r = std::fs::File::open(f)?;
            while r.read(&mut sink)? > 0 {}
        }
    }
    let (next, sent, kept, cuts) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    let errors = Mutex::new(Vec::new());
    let start = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..conns {
            s.spawn(|| {
                let mut again: Option<usize> = None;
                loop {
                    let over = |i: usize| match until {
                        Some(u) => start.elapsed() > u,
                        None => i >= files.len(),
                    };
                    let r = (|| -> anyhow::Result<()> {
                        let addr = std::net::ToSocketAddrs::to_socket_addrs(&addr)?.next().unwrap();
                        let c = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
                        c.set_read_timeout(Some(Duration::from_secs(60)))?;
                        c.set_write_timeout(Some(Duration::from_secs(60)))?;
                        let mut r = c.try_clone()?;
                        let mut w = BufWriter::with_capacity(wire::BLOCK, c);
                        w.write_all(&token)?;
                        loop {
                            let i = again.take().unwrap_or_else(|| next.fetch_add(1, Relaxed));
                            if over(i) {
                                w.write_all(&0u16.to_le_bytes())?;
                                w.flush()?;
                                return Ok(());
                            }
                            again = Some(i);
                            let f = &files[i % files.len()];
                            one(f, &mut w, &sent, rate, start)?;
                            let mut ack = [0];
                            r.read_exact(&mut ack)?;
                            anyhow::ensure!(ack[0] == 1, "refused: {}", f.display());
                            kept.fetch_add(1, Relaxed);
                            again = None;
                        }
                    })();
                    match r {
                        Ok(()) => break,
                        Err(e) => {
                            let at = start.elapsed().as_secs_f64();
                            println!("{at:7.1} s  cut off: {e:#}");
                            cuts.fetch_add(1, Relaxed);
                            if until.is_none_or(|u| start.elapsed() > u) {
                                errors.lock().unwrap().push(format!("{e:#}"));
                                break;
                            }
                            std::thread::sleep(Duration::from_secs(5));
                        }
                    }
                }
            });
        }
    });
    let t = start.elapsed().as_secs_f64();
    let n = sent.load(Relaxed) as f64 / 1e6;
    println!(
        "{} files, {n:.0} MB in {t:.1} s = {:.1} MB/s ({conns} at once, {} cut-offs)",
        kept.load(Relaxed), n / t, cuts.load(Relaxed)
    );
    anyhow::ensure!(errors.lock().unwrap().is_empty(), "not everything was sent");
    Ok(())
}

fn one(f: &PathBuf, w: &mut impl Write, sent: &AtomicU64, rate: Option<f64>, start: Instant) -> anyhow::Result<()> {
    let mut r = std::fs::File::open(f)?;
    let size = r.metadata()?.len();
    wire::write_header(w, f.file_name().unwrap().to_str().unwrap(), size)?;
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0; wire::BLOCK];
    let mut left = size;
    while left > 0 {
        let n = r.read(&mut buf)?;
        anyhow::ensure!(n > 0, "{} got shorter", f.display());
        h.update(&buf[..n]);
        w.write_all(&buf[..n])?;
        left -= n as u64;
        let total = sent.fetch_add(n as u64, Relaxed) + n as u64;
        if let Some(rate) = rate {
            let ahead = total as f64 / rate - start.elapsed().as_secs_f64();
            if ahead > 0.0 {
                w.flush()?;
                std::thread::sleep(Duration::from_secs_f64(ahead));
            }
        }
    }
    w.write_all(&h.digest().to_le_bytes())?;
    w.flush()?;
    Ok(())
}
