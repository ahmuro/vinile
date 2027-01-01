//! The phone's end of a copy: takes files from the computer, writes each one under a temporary
//! name, checks it and renames it.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::CoreError;
use crate::wire;

#[derive(Default)]
struct State {
    stop: AtomicBool,
    bytes: AtomicU64,
    files: AtomicU32,
    refused: AtomicU32,
    connections: AtomicU32,
    /// The longest wait for data inside a file (ms).
    longest_wait: AtomicU64,
    /// Time spent writing, flushing and renaming (ms, all connections added up).
    storing: AtomicU64,
    error: Mutex<Option<String>>,
}

#[derive(uniffi::Record)]
pub struct Progress {
    pub bytes: u64,
    pub files: u32,
    pub refused: u32,
    pub connections: u32,
    pub longest_wait_ms: u64,
    pub storing_ms: u64,
    pub error: Option<String>,
}

#[derive(uniffi::Object)]
pub struct Receiver {
    state: Arc<State>,
    port: u16,
}

#[uniffi::export]
impl Receiver {
    /// Listen on `port` (0: any) and store what arrives in `dir`. Only connections that start
    /// with `token` are listened to.
    #[uniffi::constructor]
    pub fn start(dir: String, port: u16, token: String) -> Result<Arc<Self>, CoreError> {
        let listener = TcpListener::bind(("0.0.0.0", port)).map_err(anyhow::Error::from)?;
        let port = listener.local_addr().map_err(anyhow::Error::from)?.port();
        listener.set_nonblocking(true).map_err(anyhow::Error::from)?;
        std::fs::create_dir_all(&dir).map_err(anyhow::Error::from)?;
        let state = Arc::new(State::default());
        let s = state.clone();
        std::thread::spawn(move || {
            while !s.stop.load(Relaxed) {
                match listener.accept() {
                    Ok((c, _)) => {
                        let (s, dir, token) = (s.clone(), PathBuf::from(&dir), wire::token(&token));
                        std::thread::spawn(move || {
                            if let Err(e) = serve(c, &dir, &token, &s) {
                                *s.error.lock().unwrap() = Some(format!("{e:#}"));
                            }
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        Ok(Arc::new(Receiver { state, port }))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn progress(&self) -> Progress {
        let s = &self.state;
        Progress {
            bytes: s.bytes.load(Relaxed),
            files: s.files.load(Relaxed),
            refused: s.refused.load(Relaxed),
            connections: s.connections.load(Relaxed),
            longest_wait_ms: s.longest_wait.load(Relaxed),
            storing_ms: s.storing.load(Relaxed),
            error: s.error.lock().unwrap().clone(),
        }
    }

    pub fn stop(&self) {
        self.state.stop.store(true, Relaxed);
    }
}

/// A file name and nothing else: no folders, no way out of `dir`, nothing hidden.
fn safe(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', '\0'])
}

fn serve(mut c: TcpStream, dir: &Path, token: &[u8; wire::TOKEN], s: &State) -> anyhow::Result<()> {
    c.set_nonblocking(false)?;
    c.set_read_timeout(Some(Duration::from_secs(30)))?;
    c.set_nodelay(true)?;
    let mut t = [0; wire::TOKEN];
    c.read_exact(&mut t)?;
    anyhow::ensure!(&t == token, "a connection with another token was refused");
    s.connections.fetch_add(1, Relaxed);
    let mut buf = vec![0; wire::BLOCK];
    loop {
        let n = wire::read_u16(&mut c)? as usize;
        if n == 0 || s.stop.load(Relaxed) {
            return Ok(());
        }
        c.read_exact(&mut buf[..n])?;
        let name = String::from_utf8(buf[..n].to_vec())?;
        anyhow::ensure!(safe(&name), "a name that isn't allowed: {name:?}");
        let size = wire::read_u64(&mut c)?;
        let kept = store(&mut c, dir, &name, size, &mut buf, s)?;
        c.write_all(&[kept as u8])?;
        if kept { &s.files } else { &s.refused }.fetch_add(1, Relaxed);
    }
}

/// False when what arrived isn't what was sent. An error when the connection or the storage
/// fails; the temporary file goes in both cases.
fn store(c: &mut TcpStream, dir: &Path, name: &str, size: u64, buf: &mut [u8], s: &State) -> anyhow::Result<bool> {
    // Android lets an app create only audio files and playlists under Music, judged by the
    // extension: the temporary name has to keep it. The dot hides it from other music apps.
    let tmp = dir.join(format!(".vinile-part {name}"));
    let r = (|| {
        let mut f = File::create(&tmp).map_err(|e| anyhow::anyhow!("{}: {e}", tmp.display()))?;
        let mut h = xxhash_rust::xxh3::Xxh3::new();
        let mut left = size;
        let mut storing = Duration::ZERO;
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let t = Instant::now();
            // Fill the block: small writes are slow on the shared storage.
            let mut got = 0;
            while got < want {
                match c.read(&mut buf[got..want])? {
                    0 => anyhow::bail!("cut off in {name:?}, {} bytes short", left - got as u64),
                    n => got += n,
                }
            }
            s.longest_wait.fetch_max(t.elapsed().as_millis() as u64, Relaxed);
            h.update(&buf[..got]);
            let t = Instant::now();
            f.write_all(&buf[..got])?;
            storing += t.elapsed();
            left -= got as u64;
            s.bytes.fetch_add(got as u64, Relaxed);
        }
        let good = wire::read_u64(c)? == h.digest();
        if good {
            let t = Instant::now();
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, dir.join(name))?;
            storing += t.elapsed();
        }
        s.storing.fetch_add(storing.as_millis() as u64, Relaxed);
        Ok(good)
    })();
    if !matches!(r, Ok(true)) {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}
