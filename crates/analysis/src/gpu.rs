//! Vinile's side of `vinile-gpu`, the helper that runs Discogs-EffNet (and MAEST) on the
//! graphics card.
//!
//! The helper is a separate process: a driver crash or hang ends it, never the app, and its
//! video memory is freed when it exits (it does when this handle is dropped). Every call has a
//! deadline; past it, or when the helper stops, the handle is marked failed and the caller runs
//! the processor path instead, so no track is lost. Before it is used, [`Gpu::check`] makes
//! sure it gives the processor's results and is worth it, and [`Gpu::check_maest`] does the
//! same for MAEST.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vinile_gpu_protocol::{self as proto, Hello};

use crate::effnet::{EMBEDDING_DIM, EffNet, EffNetOutput, STYLE_DIM, cosine};
use crate::maest::{self, MAEST_DIM};
use crate::mel::{N_BANDS, PATCH_FRAMES};

/// How long the helper may take to open the card and load the network.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// The first run also compiles and tunes the network's kernels (cached after the first time).
const FIRST_RUN_TIMEOUT: Duration = Duration::from_secs(300);
const RUN_TIMEOUT: Duration = Duration::from_secs(120);

/// Why the card is not used.
#[derive(Debug, Clone, PartialEq)]
pub enum NotUsed {
    /// No card, only a software renderer, no helper installed, or slower than the processor:
    /// nothing went wrong.
    Unavailable(String),
    /// It stopped, hung, or gave different results: not to be tried again on its own.
    Failed(String),
}

impl std::fmt::Display for NotUsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotUsed::Unavailable(s) | NotUsed::Failed(s) => f.write_str(s),
        }
    }
}

/// What a run gives back.
enum Output {
    EffNet(EffNetOutput),
    /// Each window's MAEST embedding.
    Maest(Vec<f32>),
}

type Reply = SyncSender<Result<Output, String>>;

struct Shared {
    pending: Mutex<HashMap<u64, Reply>>,
    /// Why it stopped working, once it has.
    failure: Mutex<Option<String>>,
    /// The last lines it wrote to stderr (for the reason it stopped).
    stderr: Mutex<VecDeque<String>>,
    /// A first result came back: kernels are compiled and tuned.
    warm: AtomicBool,
    /// Vinile let it go: its end is no failure.
    closing: AtomicBool,
}

impl Shared {
    fn fail(&self, why: String) {
        if self.closing.load(Ordering::Relaxed) {
            return;
        }
        let why = {
            let mut f = self.failure.lock().unwrap();
            if f.is_none() {
                tracing::warn!("graphics card analysis stopped: {why}");
            }
            f.get_or_insert(why).clone()
        };
        for (_, reply) in self.pending.lock().unwrap().drain() {
            let _ = reply.try_send(Err(why.clone()));
        }
    }

    /// What it said last that explains its end (a panic, an error), not Mesa's notices.
    fn last_words(&self) -> String {
        let tail = self.stderr.lock().unwrap();
        let said: Vec<&String> = tail.iter().filter(|l| !l.contains("conformant Vulkan") && !l.trim().is_empty()).collect();
        said.iter().rev().find(|l| l.contains("panicked") || l.contains("rror")).or(said.last()).map(|l| l.trim().to_string()).unwrap_or_default()
    }
}

/// A running helper.
pub struct Gpu {
    hello: Hello,
    child: Arc<Mutex<Child>>,
    /// Frames to write: a thread of its own, so a helper that stops reading can't block a
    /// caller past its deadline.
    frames: Mutex<Sender<Vec<u8>>>,
    shared: Arc<Shared>,
    next_id: AtomicU64,
}

impl Gpu {
    /// Start the helper with the EffNet model file, the MAEST one if wanted, and a directory
    /// for its kernel cache.
    pub fn start(helper: &Path, model: &Path, maest: Option<&Path>, cache: &Path) -> Result<Gpu, NotUsed> {
        let _ = std::fs::create_dir_all(cache);
        let mut cmd = Command::new(helper);
        cmd.arg("--model").arg(model).arg("--cache").arg(cache);
        if let Some(m) = maest {
            cmd.arg("--maest").arg(m);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| NotUsed::Unavailable(format!("the graphics card helper could not start ({e})")))?;
        let shared = Arc::new(Shared {
            pending: Mutex::new(HashMap::new()),
            failure: Mutex::new(None),
            stderr: Mutex::new(VecDeque::new()),
            warm: AtomicBool::new(false),
            closing: AtomicBool::new(false),
        });

        let stderr = child.stderr.take().expect("piped");
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("vinile-gpu-log".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    tracing::debug!("{line}");
                    let mut t = sh.stderr.lock().unwrap();
                    t.push_back(line);
                    if t.len() > 12 {
                        t.pop_front();
                    }
                }
            })
            .expect("thread");

        let (hello_tx, hello_rx) = channel();
        let stdout = child.stdout.take().expect("piped");
        let stdin = child.stdin.take().expect("piped");
        let child = Arc::new(Mutex::new(child));
        let (sh, ch) = (shared.clone(), child.clone());
        std::thread::Builder::new().name("vinile-gpu-read".into()).spawn(move || read_results(stdout, sh, ch, hello_tx)).expect("thread");

        let (frames, frames_rx) = channel::<Vec<u8>>();
        std::thread::Builder::new().name("vinile-gpu-write".into()).spawn(move || write_frames(stdin, frames_rx)).expect("thread");

        let hello = match hello_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(h)) => h,
            Ok(Err(e)) => {
                // It has ended, or said something else than hello and may stay for ever.
                let mut c = child.lock().unwrap();
                let _ = c.kill();
                let _ = c.wait();
                return Err(e);
            }
            Err(_) => {
                let mut c = child.lock().unwrap();
                let _ = c.kill();
                let _ = c.wait();
                let why = shared.failure.lock().unwrap().clone().unwrap_or_else(|| "the graphics card helper did not start in time".into());
                return Err(NotUsed::Failed(why));
            }
        };
        tracing::info!(
            "graphics card for analysis: {} ({}, {}), {} patches at a time{}",
            hello.name,
            hello.kind,
            hello.driver,
            hello.batch,
            if hello.maest > 0 { format!(", MAEST {} windows at a time", hello.maest) } else { String::new() }
        );
        Ok(Gpu { hello, child, frames: Mutex::new(frames), shared, next_id: AtomicU64::new(1) })
    }

    pub fn hello(&self) -> &Hello {
        &self.hello
    }

    /// Why it stopped working, once it has.
    pub fn failure(&self) -> Option<String> {
        self.shared.failure.lock().unwrap().clone()
    }

    /// It was started with MAEST.
    pub fn has_maest(&self) -> bool {
        self.hello.maest > 0
    }

    /// All patches (`[n][128][96]`, row-major) through EffNet.
    pub fn run(&self, n: usize, patches: &[f32]) -> Result<EffNetOutput, String> {
        if n > proto::MAX_PATCHES {
            return Err(format!("{n} patches are more than the helper takes"));
        }
        match self.call(proto::RUN, n, &patches[..n * proto::PATCH])? {
            Output::EffNet(o) if o.patches == n => Ok(o),
            Output::EffNet(o) => Err(format!("the graphics card helper answered for {} patches out of {n}", o.patches)),
            Output::Maest(_) => Err("the graphics card helper answered the wrong question".into()),
        }
    }

    /// All MAEST windows (`[n][1876][96]`, scaled, see [`maest::windows`]) through MAEST: each
    /// window's embedding (`[n][1536]`).
    pub fn run_maest(&self, n: usize, windows: &[f32]) -> Result<Vec<f32>, String> {
        if !self.has_maest() {
            return Err("the graphics card helper has no MAEST".into());
        }
        if n > proto::MAX_WINDOWS {
            return Err(format!("{n} windows are more than the helper takes"));
        }
        match self.call(proto::RUN_MAEST, n, &windows[..n * proto::MAEST_WINDOW])? {
            Output::Maest(o) if o.len() == n * MAEST_DIM => Ok(o),
            Output::Maest(o) => Err(format!("the graphics card helper answered for {} windows out of {n}", o.len() / MAEST_DIM)),
            Output::EffNet(_) => Err("the graphics card helper answered the wrong question".into()),
        }
    }

    fn call(&self, tag: u32, n: usize, input: &[f32]) -> Result<Output, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        self.shared.pending.lock().unwrap().insert(id, tx);
        // Asked only now: `Shared::fail` notes the failure, then answers those waiting, so one
        // that comes at any moment is either seen here or answers this call.
        if let Some(f) = self.failure() {
            self.shared.pending.lock().unwrap().remove(&id);
            return Err(f);
        }
        let mut frame = Vec::with_capacity(20 + input.len() * 4);
        let send = proto::write_frame(&mut frame, tag, &[&proto::run_header(id, n), proto::as_bytes(input)])
            .ok()
            .and_then(|_| self.frames.lock().unwrap().send(frame).ok());
        if send.is_none() {
            // It has ended: the reader thread is about to tell how.
            self.shared.pending.lock().unwrap().remove(&id);
            for _ in 0..60 {
                if let Some(f) = self.failure() {
                    return Err(f);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            self.shared.fail("the graphics card helper stopped".into());
            return Err(self.failure().unwrap_or_default());
        }
        let timeout = if self.shared.warm.load(Ordering::Relaxed) { RUN_TIMEOUT } else { FIRST_RUN_TIMEOUT };
        match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => {
                self.shared.pending.lock().unwrap().remove(&id);
                self.shared.fail(format!("the graphics card did not answer for {} s", timeout.as_secs()));
                let _ = self.child.lock().unwrap().kill();
                Err(self.failure().unwrap_or_default())
            }
            Err(RecvTimeoutError::Disconnected) => Err(self.failure().unwrap_or_else(|| "the graphics card helper stopped".into())),
        }
    }

    /// Before relying on it: the network gives the processor's results on the card (within
    /// float rounding), and the card is clearly faster than `threads` processor threads
    /// running it. Returns the card's speed in patches per second.
    pub fn check(&self, cpu: &EffNet, threads: usize) -> Result<f64, NotUsed> {
        let n = 32;
        let input = test_patches(n, 1);
        let t = Instant::now();
        let on_card = self.run(n, &input).map_err(NotUsed::Failed)?;
        tracing::info!("graphics card warmed up in {:.1} s", t.elapsed().as_secs_f64());
        let t = Instant::now();
        let on_cpu = cpu.run(n, &input).map_err(|e| NotUsed::Unavailable(format!("{e:#}")))?;
        let cpu_rate = n as f64 / t.elapsed().as_secs_f64();
        if !same_results(&on_card, &on_cpu) {
            return Err(NotUsed::Failed(format!("{} gives different results than the processor", self.hello.name)));
        }
        let n = 4 * self.hello.batch.max(16);
        let input = test_patches(n, 2);
        let t = Instant::now();
        self.run(n, &input).map_err(NotUsed::Failed)?;
        let rate = n as f64 / t.elapsed().as_secs_f64();
        let cpus = cpu_rate * threads as f64;
        tracing::info!("graphics card: {rate:.0} patches/s; processor: {cpu_rate:.0} per thread, {cpus:.0} on {threads} threads");
        if rate < 1.5 * cpus {
            return Err(NotUsed::Unavailable(format!("{} is not faster than the processor here", self.hello.name)));
        }
        Ok(rate)
    }

    /// Before relying on its MAEST: the card gives the processor's embeddings for
    /// [`maest_test_windows`] (`reference`, from [`crate::maest::Maest::run`]), within float
    /// rounding.
    pub fn check_maest(&self, reference: &[f32]) -> Result<(), NotUsed> {
        let input = maest_test_windows();
        let n = input.len() / proto::MAEST_WINDOW;
        let t = Instant::now();
        let on_card = self.run_maest(n, &input).map_err(NotUsed::Failed)?;
        tracing::info!("graphics card ready for MAEST in {:.1} s", t.elapsed().as_secs_f64());
        if reference.len() != on_card.len() {
            return Err(NotUsed::Unavailable("no processor result to check MAEST against".into()));
        }
        let worst = worst_cosine(&on_card, reference);
        tracing::info!("MAEST on the graphics card vs the processor: cosine {worst:.6}");
        if worst >= MAEST_MIN_COSINE {
            Ok(())
        } else {
            Err(NotUsed::Failed(format!("{} gives different MAEST results than the processor", self.hello.name)))
        }
    }
}

/// The card's results are the processor's, within float rounding. Both comparisons are true
/// only of numbers: a card that gives NaN doesn't pass.
fn same_results(card: &EffNetOutput, cpu: &EffNetOutput) -> bool {
    card.embeddings.len() == cpu.embeddings.len()
        && card.styles.len() == cpu.styles.len()
        && card.embeddings.as_chunks::<EMBEDDING_DIM>().0.iter().zip(cpu.embeddings.as_chunks::<EMBEDDING_DIM>().0).all(|(a, b)| cosine(a, b) >= 0.9999)
        && card.styles.iter().zip(&cpu.styles).all(|(a, b)| (a - b).abs() <= 0.002)
}

/// How far apart the two are at worst, over all windows: NaN if any of it is.
fn worst_cosine(card: &[f32], cpu: &[f32]) -> f32 {
    card.as_chunks::<MAEST_DIM>()
        .0
        .iter()
        .zip(cpu.as_chunks::<MAEST_DIM>().0)
        // The class token and the token average apart: each must agree.
        .flat_map(|(a, b)| [cosine(&a[..768], &b[..768]), cosine(&a[768..], &b[768..])])
        // (`f32::min` would pass over a NaN.)
        .fold(1f32, |worst, c| if worst.is_nan() || c >= worst { worst } else { c })
}

/// How close the card's MAEST embeddings must be to the processor's (float rounding over 12
/// transformer layers on different hardware).
const MAEST_MIN_COSINE: f32 = 0.9995;

impl Drop for Gpu {
    fn drop(&mut self) {
        self.shared.closing.store(true, Ordering::Relaxed);
        let mut c = self.child.lock().unwrap();
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// A helper that stops reading has ended (or will): the reader thread tells why.
fn write_frames(mut stdin: ChildStdin, frames: Receiver<Vec<u8>>) {
    for f in frames {
        if stdin.write_all(&f).is_err() {
            return;
        }
    }
}

/// "crashed (signal 11): <its last words>" once it has ended.
fn how_it_ended(child: &Mutex<Child>, shared: &Shared) -> String {
    use std::os::unix::process::ExitStatusExt;
    let mut status = None;
    for _ in 0..40 {
        status = child.lock().unwrap().try_wait().ok().flatten();
        if status.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let how = match status {
        Some(s) if s.signal().is_some() => format!("the graphics card helper crashed (signal {})", s.signal().unwrap_or(0)),
        Some(s) if !s.success() => format!("the graphics card helper failed (exit code {})", s.code().unwrap_or(-1)),
        _ => "the graphics card helper stopped".to_string(),
    };
    let words = shared.last_words();
    if words.is_empty() { how } else { format!("{how}: {words}") }
}

fn read_results(stdout: impl std::io::Read, shared: Arc<Shared>, child: Arc<Mutex<Child>>, hello: Sender<Result<Hello, NotUsed>>) {
    let mut r = BufReader::with_capacity(1 << 20, stdout);
    let first = proto::read_frame(&mut r);
    let started = match first {
        Ok(Some((proto::HELLO, p))) => Ok(Hello::decode(&p)),
        Ok(Some((proto::UNAVAILABLE, p))) => Err(NotUsed::Unavailable(String::from_utf8_lossy(&p).into_owned())),
        // Gone before saying anything.
        _ => Err(NotUsed::Failed(how_it_ended(&child, &shared))),
    };
    let ok = started.is_ok();
    let _ = hello.send(started);
    if !ok {
        return;
    }
    loop {
        match proto::read_frame(&mut r) {
            Ok(Some((tag @ (proto::RESULT | proto::RESULT_MAEST), p))) => {
                let Ok((id, n, data)) = proto::split_header(&p) else { break };
                let per = if tag == proto::RESULT { STYLE_DIM + EMBEDDING_DIM } else { MAEST_DIM };
                if data.len() != n * per * 4 {
                    break;
                }
                shared.warm.store(true, Ordering::Relaxed);
                let floats = proto::to_floats(data);
                let out = if tag == proto::RESULT {
                    let (styles, embeddings) = floats.split_at(n * STYLE_DIM);
                    Output::EffNet(EffNetOutput { patches: n, embeddings: embeddings.to_vec(), styles: styles.to_vec() })
                } else {
                    Output::Maest(floats)
                };
                if let Some(reply) = shared.pending.lock().unwrap().remove(&id) {
                    let _ = reply.try_send(Ok(out));
                }
            }
            Ok(Some(_)) => break,
            Ok(None) | Err(_) => break,
        }
    }
    if !shared.closing.load(Ordering::Relaxed) {
        let why = how_it_ended(&child, &shared);
        shared.fail(why);
    }
}

/// Two MAEST windows (scaled as [`maest::windows`] scales them) for [`Gpu::check_maest`].
pub fn maest_test_windows() -> Vec<f32> {
    let frames = 2 * maest::FRAMES - 1;
    let mel = test_patches(frames.div_ceil(PATCH_FRAMES), 3);
    maest::windows(&mel[..frames * N_BANDS]).1
}

/// Deterministic patches in the range of real log-mel bands, for the checks.
fn test_patches(n: usize, seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n * PATCH_FRAMES * N_BANDS)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let band = (i % N_BANDS) as f32 / N_BANDS as f32;
            // Louder low bands, like music, plus noise.
            (2.5 * (1.0 - band) + (x % 1000) as f32 / 1000.0).max(0.0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_that_are_no_numbers_never_pass_the_checks() {
        let cpu = EffNetOutput {
            patches: 2,
            embeddings: (0..2 * EMBEDDING_DIM).map(|i| (i as f32 * 0.37).sin()).collect(),
            styles: (0..2 * STYLE_DIM).map(|i| (i % 10) as f32 / 10.0).collect(),
        };
        let with = |change: &dyn Fn(&mut EffNetOutput)| {
            let mut o = EffNetOutput { patches: 2, embeddings: cpu.embeddings.clone(), styles: cpu.styles.clone() };
            change(&mut o);
            same_results(&o, &cpu)
        };
        assert!(with(&|_| {}));
        assert!(with(&|o| o.styles[3] += 0.001));
        assert!(!with(&|o| o.styles[3] += 0.01));
        assert!(!with(&|o| o.embeddings[..EMBEDDING_DIM].reverse()));
        // One value, or every one.
        assert!(!with(&|o| o.styles[2 * STYLE_DIM - 1] = f32::NAN));
        assert!(!with(&|o| o.embeddings[EMBEDDING_DIM + 5] = f32::NAN));
        assert!(!with(&|o| o.embeddings[0] = f32::INFINITY));
        assert!(!with(&|o| {
            o.embeddings.fill(f32::NAN);
            o.styles.fill(f32::NAN);
        }));

        let cpu: Vec<f32> = (0..2 * MAEST_DIM).map(|i| (i as f32 * 0.11).cos()).collect();
        assert!(worst_cosine(&cpu, &cpu) >= MAEST_MIN_COSINE);
        for i in [0, 800, MAEST_DIM, 2 * MAEST_DIM - 1] {
            let mut card = cpu.clone();
            card[i] = f32::NAN;
            assert!(worst_cosine(&card, &cpu).is_nan(), "NaN at {i}");
        }
    }

    /// Start a helper that is a shell script: `says` are the frames it can print, as files
    /// "0", "1"…, and `does` is what it does with them. It stays until it is ended.
    fn start_script(says: &[Vec<u8>], does: &str) -> (Result<Gpu, NotUsed>, Duration) {
        use std::os::unix::fs::PermissionsExt;
        // One at a time: a program that another thread still has open for writing can't start.
        static ONE: Mutex<u64> = Mutex::new(0);
        let mut n = ONE.lock().unwrap();
        *n += 1;
        let dir = std::env::temp_dir().join(format!("vinile-gpu-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, f) in says.iter().enumerate() {
            std::fs::write(dir.join(i.to_string()), f).unwrap();
        }
        let helper = dir.join("helper");
        // (The files are read before it is known to have started: they can go after that.)
        std::fs::write(&helper, format!("#!/bin/sh\ncd '{}'\nexec 3<1\n{does}\nexec sleep 20\n", dir.display())).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = Instant::now();
        let r = Gpu::start(&helper, Path::new("none"), None, &dir.join("cache"));
        let took = t.elapsed();
        let _ = std::fs::remove_dir_all(&dir);
        (r, took)
    }

    fn frame(tag: u32, parts: &[&[u8]]) -> Vec<u8> {
        let mut f = Vec::new();
        proto::write_frame(&mut f, tag, parts).unwrap();
        f
    }

    fn hello() -> Vec<u8> {
        frame(proto::HELLO, &[&Hello { name: "a script".into(), batch: 16, ..Default::default() }.encode()])
    }

    #[test]
    fn a_helper_that_starts_with_nonsense_is_ended_not_waited_for() {
        let (r, took) = start_script(&[b"something else entirely, long enough to be a frame".to_vec(), Vec::new()], "cat 0");
        assert!(matches!(r, Err(NotUsed::Failed(_))), "{:?}", r.err());
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn an_answer_for_fewer_patches_than_asked_is_an_error() {
        // The right question (the first call is number 1), but one patch of the two.
        let one = vec![0.5f32; STYLE_DIM + EMBEDDING_DIM];
        let answer = frame(proto::RESULT, &[&proto::run_header(1, 1), proto::as_bytes(&one)]);
        let (gpu, _) = start_script(&[hello(), answer], "cat 0; head -c 100 >/dev/null; cat <&3");
        let r = gpu.unwrap().run(2, &test_patches(2, 1)).map(|o| o.patches);
        assert!(r.as_ref().is_err_and(|e| e.contains("1 patches out of 2")), "{r:?}");
    }

    #[test]
    fn a_call_after_the_helper_failed_is_told_at_once() {
        let (gpu, _) = start_script(&[hello(), Vec::new()], "cat 0");
        let gpu = gpu.unwrap();
        // Two calls wait for an answer when it is ended; one comes after.
        let t = Instant::now();
        std::thread::scope(|s| {
            let waiting = [1, 2].map(|n| s.spawn({ let gpu = &gpu; move || gpu.run(n, &test_patches(n, 1)).is_err() }));
            std::thread::sleep(Duration::from_millis(200));
            let _ = gpu.child.lock().unwrap().kill();
            assert!(waiting.into_iter().all(|w| w.join().unwrap()));
        });
        assert!(gpu.run(1, &test_patches(1, 1)).is_err());
        assert!(gpu.shared.pending.lock().unwrap().is_empty());
        assert!(t.elapsed() < Duration::from_secs(10));
    }
}
