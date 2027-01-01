//! Background audio analysis (docs/design.md, Analysis): the model download, worker threads at idle priority,
//! progress, and the in-memory snapshot (similarity index, styles) the UI reads.
//!
//! Two passes: first EffNet, moods and bliss for every track (fast); then MAEST, for
//! similarity (about 12 times slower on the processor). Workers take MAEST work only when no
//! first-pass work is left, and on the processor only half of them (at most 3: each needs
//! about 0.25 GB more). Similarity switches to MAEST once nearly every track has it (see
//! `vinile_radio::Index`).
//!
//! For a large batch of new music, and for any MAEST work, the networks can run on the
//! graphics card through the `vinile-gpu` helper: workers keep decoding and doing the rest,
//! and fall back to the processor for a track whenever the card fails. A card that fails is
//! not used again until it is turned on again in Settings.
//!
//! Files are only ever opened for reading. Results go to the app's database, keyed by the
//! audio identity.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use vinile_analysis::gpu::{Gpu, NotUsed, maest_test_windows};
use vinile_analysis::{Analyzer, Cancelled, ModelUnavailable, Mood, VERSION, maest, models};
use vinile_library::{Library, contained};
use vinile_library::analysis::{AnalysisCounts, AnalysisData, PendingTrack};
use vinile_online::Http;

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Off,
    /// Fetching the models: bytes received, bytes in all.
    Downloading(u64, u64),
    /// Loading the models.
    Starting,
    Running,
    Paused,
    /// Everything present is analysed.
    Done,
    /// Analysis could not go on (no network for the models…); retried when turned on again.
    Failed(String),
}

/// The graphics card's part in analysis.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum GpuStatus {
    /// Not in use: off, or no large batch to analyse lately.
    #[default]
    Idle,
    /// Starting the helper and checking the card.
    Starting,
    /// In use (the card's name).
    Active(String),
    /// Not used, though nothing went wrong (no card, no helper, not faster): why.
    Unavailable(String),
    /// It failed and was turned off: why.
    Failed(String),
}

/// The MAEST pass.
#[derive(Debug, Clone, Default)]
pub struct MaestState {
    /// The setting.
    pub on: bool,
    /// Over the analysed tracks.
    pub counts: AnalysisCounts,
    /// Tracks per minute lately.
    pub per_minute: Option<f64>,
    /// Tracks per minute to expect, going by the first pass on this computer.
    pub expected: Option<f64>,
    /// Fetching the model: bytes received, bytes in all.
    pub download: Option<(u64, u64)>,
    /// Why it can't go on this session (the model could not be fetched or loaded).
    pub error: Option<String>,
    /// Similarity uses MAEST now (nearly every track has it).
    pub in_use: bool,
    /// Why the graphics card can't run MAEST (it does the first pass; the processor does MAEST).
    pub card_problem: Option<String>,
    /// Tracks are being done now.
    pub running: bool,
}

#[derive(Debug, Clone)]
pub struct AnalysisState {
    pub phase: Phase,
    pub counts: AnalysisCounts,
    /// Threads at work now.
    pub threads: usize,
    /// Tracks per minute lately, for "time left".
    pub per_minute: Option<f64>,
    pub gpu: GpuStatus,
    /// The graphics card used last (this session).
    pub gpu_name: Option<String>,
    pub maest: MaestState,
}

impl Default for AnalysisState {
    fn default() -> Self {
        AnalysisState {
            phase: Phase::Off,
            counts: AnalysisCounts::default(),
            threads: 0,
            per_minute: None,
            gpu: GpuStatus::Idle,
            gpu_name: None,
            maest: MaestState::default(),
        }
    }
}

impl AnalysisState {
    /// Minutes of MAEST work ahead, once there is something to go by: this pass's own speed, or
    /// while the first pass runs, what that one's speed promises (a rough guess).
    pub fn maest_minutes(&self) -> Option<f64> {
        let (c, m) = (self.counts, self.maest.counts);
        // Every track the first pass can read gets its turn.
        let left = c.total.saturating_sub(c.failed).max(m.total).saturating_sub(m.done + m.failed);
        let rate = if self.maest.running { self.maest.per_minute.or(self.maest.expected) } else { self.maest.expected };
        rate.filter(|r| *r > 0.0 && left > 0).map(|r| left as f64 / r)
    }
}

/// How much longer MAEST takes for a track than the first pass, measured (docs/design.md): with
/// the work on the graphics card, and on one processor thread.
const MAEST_COST_CARD: f64 = 6.0;
const MAEST_COST_THREAD: f64 = 12.0;

/// MAEST's tracks per minute to expect when the first pass does `per_minute`, on the card or on
/// `threads` of the processor (MAEST uses only some of them).
fn expected_maest(per_minute: f64, on_card: bool, threads: usize) -> f64 {
    if on_card { per_minute / MAEST_COST_CARD } else { per_minute / threads.max(1) as f64 * maest_cpu_slots(threads) as f64 / MAEST_COST_THREAD }
}

/// The graphics card is started only for this many tracks to analyse or more; a few new files
/// are done on the processor before it would be ready. (For MAEST any track is worth it.)
const GPU_MIN_BACKLOG: usize = 20;

/// Workers that may run MAEST on the processor at once.
fn maest_cpu_slots(threads: usize) -> usize {
    (threads / 2).clamp(1, 3)
}

/// Where the `vinile-gpu` helper is: `VINILE_GPU_HELPER`, next to this program (the build
/// folder), or where a package puts it: `../libexec/vinile/` (Fedora) or `../lib/vinile/`
/// (Arch). It is optional; without it, analysis uses the processor.
pub fn gpu_helper() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("VINILE_GPU_HELPER") {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    let exe = std::env::current_exe().ok()?;
    helper_near(exe.parent()?)
}

/// The helper for a program in `dir` (see `gpu_helper`).
fn helper_near(dir: &std::path::Path) -> Option<PathBuf> {
    ["vinile-gpu", "../libexec/vinile/vinile-gpu", "../lib/vinile/vinile-gpu"].into_iter().map(|p| dir.join(p)).find(|p| p.is_file())
}

pub enum Job {
    Enable(bool),
    /// Threads to use (0: automatic).
    Threads(usize),
    /// Whether the graphics card may be used.
    Gpu(bool),
    /// Whether to do the MAEST pass.
    Maest(bool),
    /// Delete MAEST's model (while its pass is off). Its results stay.
    DeleteMaest,
    Pause(bool),
    /// The library changed: look for files to analyse.
    Rescan,
    /// Forget all results and start over.
    Reanalyse,
}

pub enum Event {
    State(Box<AnalysisState>),
    /// New results are in: the snapshot to use from now on.
    Snapshot(Arc<Sound>),
    /// The graphics card failed (why): it is off until turned on again.
    GpuFailed(String),
}

/// What analysis knows about the library, for the UI (built off the main thread).
pub struct Sound {
    pub index: vinile_radio::Index,
    /// The strongest Discogs styles of each track (style number, activation), best first.
    pub styles: HashMap<i64, Vec<(u16, f32)>>,
    /// Each mood's scores over the library, sorted (to tell what stands out here).
    mood_scores: Vec<Vec<f32>>,
}

/// Opposite moods: a track shows at most one of each pair.
const OPPOSITES: [(Mood, Mood); 3] = [(Mood::Happy, Mood::Sad), (Mood::Relaxed, Mood::Aggressive), (Mood::Acoustic, Mood::Electronic)];

impl Sound {
    /// The share of the library scoring below `p` on `mood` (0 to 1).
    fn percentile(&self, mood: Mood, p: f32) -> f32 {
        let v = &self.mood_scores[mood.ix()];
        if v.is_empty() {
            return 0.0;
        }
        v.partition_point(|x| *x < p) as f32 / v.len() as f32
    }

    /// The moods that describe a track: clearly present (p ≥ 0.5) and among the strongest
    /// quarter of the library for that mood, at most three, the most distinctive first. The
    /// mood models are independent yes/no classifiers, so "relaxed" scores high almost
    /// everywhere and a track can score high on both happy and sad; ranking within the
    /// library keeps what is characteristic.
    pub fn moods_of(&self, id: i64) -> Vec<(Mood, f32)> {
        let Some(m) = self.index.moods(id) else { return Vec::new() };
        let mut v: Vec<(Mood, f32)> =
            Mood::ALL.iter().map(|&x| (x, self.percentile(x, m[x.ix()]))).filter(|(x, pc)| m[x.ix()] >= 0.5 && *pc >= 0.75).collect();
        for (a, b) in OPPOSITES {
            let pa = v.iter().find(|x| x.0 == a).map(|x| x.1);
            let pb = v.iter().find(|x| x.0 == b).map(|x| x.1);
            if let (Some(pa), Some(pb)) = (pa, pb) {
                let drop = if pa >= pb { b } else { a };
                v.retain(|x| x.0 != drop);
            }
        }
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v.truncate(3);
        v
    }

    /// "Shoegaze", "Dream Pop" (the part after "Rock---").
    pub fn style_name(n: u16) -> &'static str {
        static NAMES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
        let names = NAMES.get_or_init(|| vinile_analysis::STYLES.lines().collect());
        names.get(n as usize).map(|s| s.rsplit("---").next().unwrap_or(s)).unwrap_or("")
    }
}

/// Automatic thread count: half the cores, at most 6 (it runs at idle priority either way).
pub fn auto_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(2).clamp(1, 6)
}

pub fn models_dir(lib: &Library) -> PathBuf {
    lib.paths().data.join("models")
}

/// Handle to the analysis thread.
pub struct Analysis {
    tx: Sender<Job>,
    pub events: Receiver<Event>,
}

impl Analysis {
    pub fn start(lib: Arc<Library>, enabled: bool, threads: usize, gpu: bool, maest: bool) -> Analysis {
        limit_arenas();
        let (tx, rx) = channel();
        let (etx, events) = channel();
        let started = std::thread::Builder::new()
            .name("vinile-analysis".into())
            .spawn(move || Coordinator::new(lib, rx, etx, enabled, threads, gpu, maest).run());
        // Without it there is no analysis this time; the music plays all the same.
        if let Err(e) = started {
            tracing::error!("analysis could not start: {e}");
        }
        Analysis { tx, events }
    }

    pub fn send(&self, job: Job) {
        let _ = self.tx.send(job);
    }
}

/// Lowest priority for this thread: the scheduler's idle class for CPU and for disk.
fn set_idle_priority() {
    // SAFETY: plain syscalls on the calling thread with valid arguments.
    unsafe {
        let param = libc::sched_param { sched_priority: 0 };
        if libc::sched_setscheduler(0, libc::SCHED_IDLE, &param) != 0 {
            libc::setpriority(libc::PRIO_PROCESS, 0, 19);
        }
        const IOPRIO_WHO_PROCESS: libc::c_long = 1;
        const IOPRIO_CLASS_IDLE: libc::c_long = 3;
        libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0 as libc::c_long, IOPRIO_CLASS_IDLE << 13);
    }
}

/// Give memory freed by an analysis back to the system. A track's working set (the decoded
/// signal, mel patches, network activations) is 100 MB or more, and the allocator would
/// otherwise keep it in each worker's arena long after the work is done.
fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only returns free pages to the kernel.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Keep big buffers out of the allocator's arenas. glibc raises its mmap threshold to the
/// size of the largest buffer freed so far (the decoded signal: tens of MB), and its trim
/// threshold to twice that, so every worker's arena would keep that much at its end after
/// the work is done, where `malloc_trim` doesn't reach. Fixed thresholds: buffers of 8 MB
/// or more get their own mapping (returned when freed), and arenas give back free space
/// beyond 8 MB at their end. The network's per-layer buffers are smaller and still reused.
fn limit_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: mallopt only changes allocator tuning parameters.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 8 << 20);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 8 << 20);
    }
}

struct Shared {
    queue: Mutex<VecDeque<PendingTrack>>,
    /// Analysed tracks waiting for their MAEST embedding.
    maest_queue: Mutex<VecDeque<PendingTrack>>,
    /// Workers may take MAEST work (wanted, and the model is here).
    maest_on: AtomicBool,
    /// Workers with a number below this may run MAEST on the processor.
    maest_cpu_slots: AtomicUsize,
    /// The graphics card is being started: MAEST waits for it rather than loading the
    /// processor's copy for a moment.
    gpu_starting: AtomicBool,
    /// Audio being analysed right now (so a rescan doesn't queue it twice).
    in_flight: Mutex<HashSet<String>>,
    paused: AtomicBool,
    quit: AtomicBool,
    /// Workers with a number at or above this stop.
    wanted: AtomicUsize,
    /// The graphics card, while it is in use.
    gpu: RwLock<Option<Arc<Gpu>>>,
}

enum WorkerMsg {
    Finished { ok: bool, maest: bool },
    /// MAEST could not be loaded: why.
    MaestUnavailable(String),
    /// The MAEST model download: progress (bytes so far, in all), then how it ended: the model
    /// is there, it was told to stop (`false`), or why it failed.
    MaestProgress(u64, u64),
    MaestDownloaded(Result<bool, String>),
    Exited(usize),
    /// The graphics card is started and checked, or why not.
    /// The card, and why it can't run MAEST if it was asked to and can't.
    Gpu(Result<Arc<Gpu>, NotUsed>, Option<String>),
}

fn worker(n: usize, shared: Arc<Shared>, analyzer: Arc<Analyzer>, lib: Arc<Library>, tx: Sender<WorkerMsg>) {
    set_idle_priority();
    let stop = || shared.quit.load(Ordering::Relaxed) || shared.paused.load(Ordering::Relaxed) || n >= shared.wanted.load(Ordering::Relaxed);
    while !stop() {
        // First-pass work first; then MAEST (on the processor only for the first few workers).
        let first = shared.queue.lock().unwrap().pop_front();
        let (job, maest) = match first {
            Some(j) => (j, false),
            None => {
                if !shared.maest_on.load(Ordering::Relaxed) {
                    break;
                }
                let on_card = shared.gpu.read().unwrap().as_ref().is_some_and(|g| g.has_maest());
                if !on_card && (n >= shared.maest_cpu_slots.load(Ordering::Relaxed) || shared.gpu_starting.load(Ordering::Relaxed)) {
                    break;
                }
                match shared.maest_queue.lock().unwrap().pop_front() {
                    Some(j) => (j, true),
                    None => break,
                }
            }
        };
        shared.in_flight.lock().unwrap().insert(job.audio_id.clone());
        let gpu = shared.gpu.read().unwrap().clone();
        // A panic on one file (a damaged one can trip the decoder or a model) fails that file
        // only: it is marked below and not tried again, and this worker goes on.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if maest {
                // (One track can take most of a minute on the processor: turned off, it stops.)
                let stop = || stop() || !shared.maest_on.load(Ordering::Relaxed);
                analyzer.analyze_maest(&job.path, &stop, gpu.as_deref()).map(|m| {
                    if let Err(e) = lib.save_maest(&job.audio_id, maest::VERSION, m.seconds, Ok(&m.embedding)) {
                        tracing::warn!("could not save MAEST: {e:#}");
                    }
                })
            } else {
                analyzer.analyze(&job.path, &stop, gpu.as_deref()).map(|a| {
                    let data = AnalysisData { embedding: a.embedding, styles: a.styles, moods: a.moods.to_vec(), bliss: a.bliss };
                    if let Err(e) = lib.save_analysis(&job.audio_id, VERSION, a.seconds, Ok(&data)) {
                        tracing::warn!("could not save analysis: {e:#}");
                    }
                })
            }
        }))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the analysis failed on this file")));
        drop(gpu);
        shared.in_flight.lock().unwrap().remove(&job.audio_id);
        release_memory();
        let queue = if maest { &shared.maest_queue } else { &shared.queue };
        match result {
            Ok(()) => {
                let _ = tx.send(WorkerMsg::Finished { ok: true, maest });
            }
            Err(e) if e.is::<Cancelled>() => {
                // (MAEST turned off: its queue was emptied, and turning it on looks again.)
                if !maest || shared.maest_on.load(Ordering::Relaxed) {
                    queue.lock().unwrap().push_front(job);
                }
                break;
            }
            Err(e) if e.is::<ModelUnavailable>() => {
                queue.lock().unwrap().push_front(job);
                let _ = tx.send(WorkerMsg::MaestUnavailable(format!("{e:#}")));
                break;
            }
            Err(e) => {
                // A file that moved meanwhile is found again under its new name; only a file
                // that is there and can't be analysed is marked.
                if job.path.exists() {
                    tracing::info!("could not analyse {}{}: {e:#}", job.path.display(), if maest { " with MAEST" } else { "" });
                    let why = format!("{e:#}");
                    let _ = if maest { lib.save_maest(&job.audio_id, maest::VERSION, 0.0, Err(&why)) } else { lib.save_analysis(&job.audio_id, VERSION, 0.0, Err(&why)) };
                }
                let _ = tx.send(WorkerMsg::Finished { ok: false, maest });
            }
        }
    }
    // Let go of the models before saying so: the last one out frees them.
    drop(analyzer);
    release_memory();
    let _ = tx.send(WorkerMsg::Exited(n));
}

struct Coordinator {
    lib: Arc<Library>,
    http: Http,
    rx: Receiver<Job>,
    tx: Sender<Event>,
    enabled: bool,
    threads_setting: usize,
    shared: Arc<Shared>,
    analyzer: Option<Arc<Analyzer>>,
    /// The model files are all there (checked once per run, or after a failure).
    models_ready: bool,
    running: Vec<bool>,
    /// The worker threads, joined when they stop (so their thread-local buffers are freed
    /// before memory is given back).
    handles: Vec<Option<std::thread::JoinHandle<()>>>,
    done_tx: Sender<WorkerMsg>,
    done_rx: Receiver<WorkerMsg>,
    state: AnalysisState,
    /// The graphics card may be used (the setting).
    gpu_allowed: bool,
    /// The helper is being started and checked.
    gpu_starting: bool,
    /// It was found unavailable this session: not tried again until analysis or the
    /// setting is turned on again.
    gpu_unavailable: bool,
    /// The card can't run MAEST (this session, until the card is turned on again).
    gpu_no_maest: bool,
    /// Look for work again (start, library change, resume).
    need_scan: bool,
    /// Finish times of recent tracks, for the rate.
    finished: VecDeque<Instant>,
    /// The MAEST pass is wanted (the setting).
    maest_wanted: bool,
    /// Its model is here and checked.
    maest_ready: bool,
    maest_downloading: bool,
    /// Tells the download in progress to stop.
    maest_stop_download: Arc<AtomicBool>,
    /// Finish times of recent MAEST tracks.
    maest_finished: VecDeque<Instant>,
    /// Look for tracks waiting for MAEST (when its queue runs dry).
    need_maest_scan: bool,
    since_snapshot: usize,
    last_snapshot: Instant,
    failed_at: Option<Instant>,
}

impl Coordinator {
    fn new(lib: Arc<Library>, rx: Receiver<Job>, tx: Sender<Event>, enabled: bool, threads: usize, gpu: bool, maest: bool) -> Self {
        let (done_tx, done_rx) = channel();
        Coordinator {
            lib,
            http: Http::new(),
            rx,
            tx,
            enabled,
            threads_setting: threads,
            shared: Arc::new(Shared {
                queue: Mutex::new(VecDeque::new()),
                maest_queue: Mutex::new(VecDeque::new()),
                maest_on: AtomicBool::new(false),
                maest_cpu_slots: AtomicUsize::new(1),
                gpu_starting: AtomicBool::new(false),
                in_flight: Mutex::new(HashSet::new()),
                paused: AtomicBool::new(false),
                quit: AtomicBool::new(false),
                wanted: AtomicUsize::new(0),
                gpu: RwLock::new(None),
            }),
            analyzer: None,
            models_ready: false,
            running: Vec::new(),
            handles: Vec::new(),
            done_tx,
            done_rx,
            state: AnalysisState::default(),
            gpu_allowed: gpu,
            gpu_starting: false,
            gpu_unavailable: false,
            gpu_no_maest: false,
            need_scan: true,
            finished: VecDeque::new(),
            maest_wanted: maest,
            maest_ready: false,
            maest_downloading: false,
            maest_stop_download: Arc::default(),
            maest_finished: VecDeque::new(),
            need_maest_scan: true,
            since_snapshot: 0,
            last_snapshot: Instant::now(),
            failed_at: None,
        }
    }

    fn threads(&self) -> usize {
        if self.threads_setting == 0 { auto_threads() } else { self.threads_setting }
    }

    fn publish(&mut self) {
        self.state.threads = self.running.iter().filter(|r| **r).count();
        let _ = self.tx.send(Event::State(Box::new(self.state.clone())));
    }

    fn count(&mut self) {
        if let Ok(c) = self.lib.reader() {
            self.state.counts = Library::analysis_counts(&c, VERSION).unwrap_or_default();
            self.state.maest.counts = Library::maest_counts(&c, maest::VERSION).unwrap_or_default();
        }
        self.state.maest.on = self.maest_wanted;
    }

    /// Workers may take MAEST work.
    fn maest_on(&self) -> bool {
        self.maest_wanted && self.maest_ready && self.state.maest.error.is_none()
    }

    fn snapshot(&mut self) {
        self.since_snapshot = 0;
        self.last_snapshot = Instant::now();
        let t = Instant::now();
        let Ok((rows, maest)) = self.lib.reader().and_then(|c| Ok((Library::load_analysis(&c)?, Library::load_maest(&c)?))) else { return };
        let features: Vec<vinile_radio::Features> = rows
            .iter()
            .map(|(id, d)| vinile_radio::Features {
                id: *id,
                embedding: &d.embedding,
                maest: maest.get(id).map(Vec::as_slice),
                moods: &d.moods,
                bliss: d.bliss.as_deref(),
            })
            .collect();
        let index = vinile_radio::Index::build(&features, self.maest_wanted);
        let in_use = index.space() == vinile_radio::Space::Maest;
        if in_use != self.state.maest.in_use {
            tracing::info!("similarity now uses {}", if in_use { "MAEST" } else { "EffNet" });
            self.state.maest.in_use = in_use;
            self.publish();
        }
        let styles = rows
            .iter()
            .map(|(id, d)| {
                let mut s: Vec<(u16, f32)> = d.styles.iter().enumerate().map(|(i, v)| (i as u16, *v)).collect();
                s.sort_by(|a, b| b.1.total_cmp(&a.1));
                s.truncate(5);
                (*id, s)
            })
            .collect();
        let mut mood_scores: Vec<Vec<f32>> = vec![Vec::with_capacity(rows.len()); Mood::ALL.len()];
        for (_, d) in &rows {
            for (k, v) in d.moods.iter().enumerate().take(Mood::ALL.len()) {
                mood_scores[k].push(*v);
            }
        }
        mood_scores.iter_mut().for_each(|v| v.sort_by(f32::total_cmp));
        tracing::debug!("analysis snapshot: {} tracks ({} in similarity) in {} ms", index.len(), index.vectors(), t.elapsed().as_millis());
        let _ = self.tx.send(Event::Snapshot(Arc::new(Sound { index, styles, mood_scores })));
    }

    fn run(mut self) {
        self.count();
        self.snapshot();
        if self.enabled {
            self.state.phase = Phase::Starting;
        }
        self.publish();
        loop {
            match self.rx.recv_timeout(Duration::from_millis(250)) {
                Ok(job) => self.handle(job),
                Err(RecvTimeoutError::Disconnected) => {
                    self.shared.quit.store(true, Ordering::Relaxed);
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            while let Ok(job) = self.rx.try_recv() {
                self.handle(job);
            }
            self.collect();
            self.step();
        }
    }

    fn handle(&mut self, job: Job) {
        match job {
            Job::Enable(on) => {
                self.enabled = on;
                self.failed_at = None;
                self.models_ready = false;
                self.gpu_unavailable = false;
                self.gpu_no_maest = false;
                self.state.maest.card_problem = None;
                if !on {
                    self.stop_gpu();
                }
                if on {
                    self.need_scan = true;
                    if !self.shared.paused.load(Ordering::Relaxed) {
                        self.state.phase = Phase::Starting;
                    }
                } else {
                    self.shared.wanted.store(0, Ordering::Relaxed);
                    self.shared.paused.store(false, Ordering::Relaxed);
                    self.shared.queue.lock().unwrap().clear();
                    self.shared.maest_queue.lock().unwrap().clear();
                    self.stop_maest_download();
                    self.state.phase = Phase::Off;
                }
                self.state.maest.error = None;
                self.need_maest_scan = true;
                self.publish();
            }
            Job::Threads(n) => {
                self.threads_setting = n;
                if self.enabled && !self.shared.paused.load(Ordering::Relaxed) {
                    self.shared.wanted.store(self.threads(), Ordering::Relaxed);
                }
            }
            Job::Gpu(on) => {
                self.gpu_allowed = on;
                self.gpu_unavailable = false;
                self.gpu_no_maest = false;
                self.state.maest.card_problem = None;
                if !on {
                    self.stop_gpu();
                }
                if matches!(self.state.gpu, GpuStatus::Failed(_) | GpuStatus::Unavailable(_)) {
                    self.state.gpu = GpuStatus::Idle;
                }
                self.publish();
            }
            Job::Maest(on) => {
                self.maest_wanted = on;
                self.state.maest.error = None;
                self.need_maest_scan = true;
                if !on {
                    self.shared.maest_queue.lock().unwrap().clear();
                    self.shared.maest_on.store(false, Ordering::Relaxed);
                    self.stop_maest_download();
                }
                self.count();
                // Similarity follows at once (back to EffNet, or MAEST if it is all there).
                self.snapshot();
                self.publish();
            }
            Job::DeleteMaest => {
                if !self.maest_wanted {
                    self.maest_ready = false;
                    let file = models_dir(&self.lib).join(models::MAEST.file);
                    match std::fs::remove_file(&file) {
                        Ok(()) => tracing::info!("deleted {}", file.display()),
                        Err(e) => tracing::warn!("could not delete {}: {e}", file.display()),
                    }
                }
                self.publish();
            }
            Job::Pause(p) if self.enabled => {
                self.shared.paused.store(p, Ordering::Relaxed);
                // Paused to free the computer: the card's memory too.
                if p {
                    self.stop_gpu();
                }
                {
                    self.state.phase = if p { Phase::Paused } else { Phase::Running };
                    self.need_scan |= !p;
                }
                self.publish();
            }
            Job::Pause(_) => {}
            Job::Rescan => {
                self.need_scan = true;
                self.need_maest_scan = true;
                // Tracks came, went or changed files (a replaced file keeps its track and takes
                // the new file's results, a file that came back has its old ones): the
                // snapshot follows now, not only once something new has been analysed.
                self.snapshot();
            }
            Job::Reanalyse => {
                self.shared.queue.lock().unwrap().clear();
                self.shared.maest_queue.lock().unwrap().clear();
                self.need_maest_scan = true;
                let _ = self.lib.clear_analysis();
                self.count();
                self.need_scan = true;
                self.snapshot();
                self.publish();
            }
        }
    }

    /// Results from the workers.
    fn collect(&mut self) {
        let mut changed = false;
        while let Ok(m) = self.done_rx.try_recv() {
            match m {
                WorkerMsg::Finished { ok, maest } => {
                    if maest { &mut self.maest_finished } else { &mut self.finished }.push_back(Instant::now());
                    self.since_snapshot += usize::from(ok);
                    // A newly analysed track is ready for MAEST.
                    self.need_maest_scan |= ok && !maest;
                    changed = true;
                }
                WorkerMsg::MaestUnavailable(why) => self.maest_unavailable(why),
                WorkerMsg::MaestProgress(got, total) => {
                    if !self.maest_stop_download.load(Ordering::Relaxed) {
                        self.state.maest.download = Some((got, total));
                        self.publish();
                    }
                }
                WorkerMsg::MaestDownloaded(r) => {
                    self.maest_downloading = false;
                    self.state.maest.download = None;
                    match r {
                        Ok(true) => {
                            self.maest_ready = true;
                            self.need_maest_scan = true;
                        }
                        // Turned off meanwhile. (On again already: `fetch_maest` starts over.)
                        Ok(false) => tracing::info!("MAEST was turned off: its download stopped"),
                        Err(why) => self.maest_unavailable(why),
                    }
                    self.publish();
                }
                WorkerMsg::Exited(n) => {
                    if let Some(r) = self.running.get_mut(n) {
                        *r = false;
                    }
                    if let Some(h) = self.handles.get_mut(n).and_then(Option::take) {
                        let _ = h.join();
                    }
                    changed = true;
                }
                WorkerMsg::Gpu(r, no_maest) => {
                    self.gpu_starting = false;
                    self.shared.gpu_starting.store(false, Ordering::Relaxed);
                    if let Some(why) = no_maest {
                        tracing::info!("MAEST runs on the processor: the graphics card can't ({why})");
                        self.gpu_no_maest = true;
                        self.state.maest.card_problem = Some(why);
                    }
                    match r {
                        // Still wanted (not paused, turned off or finished meanwhile).
                        Ok(gpu) if self.enabled && self.gpu_allowed && self.state.phase == Phase::Running && !self.shared.paused.load(Ordering::Relaxed) => {
                            let name = gpu.hello().name.clone();
                            *self.shared.gpu.write().unwrap() = Some(gpu);
                            // Much faster from now on: the rates start over.
                            self.finished.clear();
                            self.maest_finished.clear();
                            self.state.per_minute = None;
                            self.state.maest.per_minute = None;
                            self.state.gpu = GpuStatus::Active(name.clone());
                            self.state.gpu_name = Some(name);
                        }
                        Ok(_) => self.state.gpu = GpuStatus::Idle,
                        Err(NotUsed::Unavailable(why)) => {
                            tracing::info!("graphics card not used for analysis: {why}");
                            self.gpu_unavailable = true;
                            self.state.gpu = GpuStatus::Unavailable(why);
                        }
                        Err(NotUsed::Failed(why)) => self.gpu_failed(why),
                    }
                    self.publish();
                }
            }
        }
        if !changed {
            return;
        }
        self.state.per_minute = rate(&mut self.finished);
        self.state.maest.per_minute = rate(&mut self.maest_finished);
        // (Not once the first pass is over: its speed is no longer measured.)
        if let (Some(r), false) = (self.state.per_minute, self.state.maest.running) {
            // While the card is on its way, or when it can't run MAEST, this speed says nothing.
            let card = self.shared.gpu.read().unwrap().is_some();
            let tells = !self.gpu_starting && !(card && self.gpu_no_maest);
            self.state.maest.expected = tells.then(|| expected_maest(r, card, self.threads()));
        }
        self.count();
        // The first results quickly (radio becomes usable), then once a minute.
        let first = self.state.counts.done <= 12 && self.since_snapshot >= 4;
        if self.since_snapshot > 0 && (first || self.last_snapshot.elapsed() > Duration::from_secs(60)) {
            self.snapshot();
        }
        self.publish();
    }

    /// Download, load, queue and start workers as needed.
    fn step(&mut self) {
        self.watch_gpu();
        if !self.enabled || self.failed_at.is_some() {
            return;
        }
        // The models are fetched as soon as analysis is turned on.
        if !self.models_ready {
            if let Err(e) = self.download_models() {
                self.fail(e);
                return;
            }
            self.models_ready = true;
        }
        self.fetch_maest();
        if self.shared.paused.load(Ordering::Relaxed) {
            return;
        }
        let maest_on = self.maest_on();
        self.shared.maest_on.store(maest_on, Ordering::Relaxed);
        if maest_on && self.need_maest_scan && self.shared.maest_queue.lock().unwrap().is_empty() {
            self.need_maest_scan = false;
            let pending = self.lib.pending_maest(maest::VERSION).unwrap_or_default();
            let busy: HashSet<String> = self.shared.in_flight.lock().unwrap().clone();
            self.shared.maest_queue.lock().unwrap().extend(pending.into_iter().filter(|p| !busy.contains(&p.audio_id)));
        }
        if self.need_scan {
            self.need_scan = false;
            let pending = self.lib.pending_analysis(VERSION).unwrap_or_default();
            let busy: HashSet<String> = self.shared.in_flight.lock().unwrap().clone();
            let mut q = self.shared.queue.lock().unwrap();
            let queued: HashSet<String> = q.iter().map(|p| p.audio_id.clone()).collect();
            for p in pending {
                if !busy.contains(&p.audio_id) && !queued.contains(&p.audio_id) {
                    q.push_back(p);
                }
            }
        }
        let first_pass = !self.shared.queue.lock().unwrap().is_empty();
        let maest_work = maest_on && !self.shared.maest_queue.lock().unwrap().is_empty();
        let has_work = first_pass || maest_work;
        // A helper started without MAEST (its model came later) makes way for one with it; one
        // that can't run MAEST has nothing left to do once only MAEST is left.
        let without_maest = self.shared.gpu.read().unwrap().as_ref().is_some_and(|g| !g.has_maest());
        if without_maest && ((maest_work && !self.gpu_no_maest) || (!first_pass && self.gpu_no_maest)) {
            self.stop_gpu();
        }
        let on_card = self.shared.gpu.read().unwrap().as_ref().is_some_and(|g| g.has_maest());
        // MAEST on the processor: only a few at once (memory).
        let wanted = if !first_pass && maest_work && !on_card { maest_cpu_slots(self.threads()) } else { self.threads() };
        self.shared.maest_cpu_slots.store(maest_cpu_slots(self.threads()), Ordering::Relaxed);
        self.shared.wanted.store(wanted, Ordering::Relaxed);
        if self.running.len() < wanted {
            self.running.resize(wanted, false);
            self.handles.resize_with(wanted, || None);
        }
        if has_work {
            // Loaded only while there is something to analyse (they take about 100 MB).
            if self.analyzer.is_none() {
                self.state.phase = Phase::Starting;
                self.publish();
                let t = Instant::now();
                match Analyzer::load(&models_dir(&self.lib)) {
                    Ok(a) => {
                        tracing::info!("analysis models loaded in {} ms", t.elapsed().as_millis());
                        self.analyzer = Some(Arc::new(a));
                    }
                    Err(e) => {
                        self.fail(e);
                        return;
                    }
                }
            }
            let analyzer = self.analyzer.clone().expect("loaded");
            self.start_gpu(&analyzer);
            // Only MAEST left and the card on its way: wait for it.
            let spawn = if !first_pass && !on_card && self.gpu_starting { 0 } else { wanted };
            for n in 0..spawn {
                if !self.running[n] {
                    self.running[n] = true;
                    let (shared, analyzer, lib, tx) = (self.shared.clone(), analyzer.clone(), self.lib.clone(), self.done_tx.clone());
                    let spawned = std::thread::Builder::new()
                        .name(format!("vinile-analyse-{n}"))
                        .stack_size(8 << 20)
                        .spawn(move || worker(n, shared, analyzer, lib, tx));
                    match spawned {
                        Ok(h) => self.handles[n] = Some(h),
                        Err(_) => self.running[n] = false,
                    }
                }
            }
        }
        let busy = self.running.iter().any(|r| *r);
        let phase = if has_work || busy { Phase::Running } else { Phase::Done };
        let maest_running = phase == Phase::Running && !first_pass && maest_work;
        if self.state.maest.running != maest_running {
            self.state.maest.running = maest_running;
            self.publish();
        }
        if phase == Phase::Done {
            self.stop_gpu();
        }
        if phase == Phase::Done && self.analyzer.take().is_some() {
            release_memory();
        }
        if self.state.phase != phase {
            if phase == Phase::Done && self.since_snapshot > 0 {
                self.snapshot();
            }
            self.state.phase = phase;
            self.publish();
        }
    }

    /// Start the graphics card for a large batch, when allowed and not known not to work.
    /// The workers go on with the processor until it is ready.
    fn start_gpu(&mut self, analyzer: &Arc<Analyzer>) {
        if !self.gpu_allowed || self.gpu_starting || self.gpu_unavailable || self.shared.gpu.read().unwrap().is_some() {
            return;
        }
        let maest_on = self.maest_on() && !self.gpu_no_maest;
        if self.shared.queue.lock().unwrap().len() < GPU_MIN_BACKLOG && !(maest_on && !self.shared.maest_queue.lock().unwrap().is_empty()) {
            return;
        }
        let Some(helper) = gpu_helper() else {
            tracing::info!("graphics card not used for analysis: vinile-gpu is not installed");
            self.gpu_unavailable = true;
            self.state.gpu = GpuStatus::Unavailable("the graphics card helper is not installed".into());
            self.publish();
            return;
        };
        self.gpu_starting = true;
        self.shared.gpu_starting.store(true, Ordering::Relaxed);
        self.state.gpu = GpuStatus::Starting;
        self.publish();
        let model = models_dir(&self.lib).join(models::EFFNET);
        let maest_model = maest_on.then(|| models_dir(&self.lib).join(models::MAEST.file));
        let cache = self.lib.paths().cache.join("gpu");
        let (analyzer, threads, tx) = (analyzer.clone(), self.threads(), self.done_tx.clone());
        // The card, and why it can't run MAEST if it was asked to and can't.
        let start = move || -> (Result<Arc<Gpu>, NotUsed>, Option<String>) {
            let effnet_only = || Gpu::start(&helper, &model, None, &cache).and_then(|g| g.check(analyzer.effnet(), threads).map(|_| Arc::new(g)));
            let Some(m) = maest_model else { return (effnet_only(), None) };
            // With MAEST; a card that can't run it (too little memory, different results) still
            // does the first pass, and MAEST goes to the processor.
            let with_maest = match Gpu::start(&helper, &model, Some(&m), &cache) {
                Err(e) => Err(e.to_string()),
                Ok(g) => match g.check(analyzer.effnet(), threads) {
                    // The card itself is the problem: no second try.
                    Err(e) => return (Err(e), None),
                    Ok(_) => maest_reference(&m, &cache)
                        .map_err(|e| format!("{e:#}"))
                        .and_then(|reference| g.check_maest(&reference).map_err(|e| e.to_string()))
                        .map(|()| Arc::new(g)),
                },
            };
            match with_maest {
                Ok(g) => (Ok(g), None),
                Err(why) => match effnet_only() {
                    Ok(g) => (Ok(g), Some(why)),
                    Err(e) => (Err(e), None),
                },
            }
        };
        let spawned = std::thread::Builder::new().name("vinile-gpu-start".into()).spawn(move || {
            // An answer always comes, whatever happens: MAEST waits for the card until then.
            let (gpu, no_maest) = contained(|| Ok(start())).unwrap_or_else(|e| (Err(NotUsed::Failed(e.to_string())), None));
            let _ = tx.send(WorkerMsg::Gpu(gpu, no_maest));
        });
        if spawned.is_err() {
            self.gpu_starting = false;
            self.shared.gpu_starting.store(false, Ordering::Relaxed);
        }
    }

    /// A card that stopped working is let go (the workers already went back to the processor).
    fn watch_gpu(&mut self) {
        let failure = self.shared.gpu.read().unwrap().as_ref().and_then(|g| g.failure());
        if let Some(why) = failure {
            self.gpu_failed(why);
        }
    }

    fn gpu_failed(&mut self, why: String) {
        self.stop_gpu();
        self.gpu_allowed = false;
        self.state.gpu = GpuStatus::Failed(why.clone());
        let _ = self.tx.send(Event::GpuFailed(why));
        self.publish();
    }

    /// Let go of the card (its helper exits when the last track using it is done).
    fn stop_gpu(&mut self) {
        if self.shared.gpu.write().unwrap().take().is_some() {
            self.state.gpu = GpuStatus::Idle;
        }
    }

    /// MAEST can't go on this session (no model, or it doesn't load): similarity stays on
    /// EffNet. Turning MAEST or analysis off and on tries again.
    fn maest_unavailable(&mut self, why: String) {
        tracing::warn!("MAEST pass stopped: {why}");
        self.state.maest.error = Some(why);
        self.maest_ready = false;
        self.shared.maest_on.store(false, Ordering::Relaxed);
        self.shared.maest_queue.lock().unwrap().clear();
        self.publish();
    }

    /// Fetch the MAEST model in the background when it is wanted and not here (the first pass
    /// goes on meanwhile).
    fn fetch_maest(&mut self) {
        if !self.maest_wanted || self.maest_ready || self.maest_downloading || self.state.maest.error.is_some() {
            return;
        }
        let dir = models_dir(&self.lib);
        if models::present(&dir, &models::MAEST) {
            self.maest_ready = true;
            self.need_maest_scan = true;
            return;
        }
        self.maest_downloading = true;
        self.state.maest.download = Some((0, models::MAEST.size));
        self.publish();
        self.maest_stop_download = Arc::default();
        let (tx, stop) = (self.done_tx.clone(), self.maest_stop_download.clone());
        let spawned = std::thread::Builder::new().name("vinile-maest-download".into()).spawn(move || {
            set_idle_priority();
            let http = Http::new();
            let mut last = 0u64;
            let r = contained(|| {
                download_model(&http, &dir, &models::MAEST, &mut |got| {
                    if got.saturating_sub(last) > 2 << 20 {
                        last = got;
                        let _ = tx.send(WorkerMsg::MaestProgress(got, models::MAEST.size));
                    }
                    !stop.load(Ordering::Relaxed)
                })
            });
            let _ = tx.send(WorkerMsg::MaestDownloaded(match r {
                Ok(()) => Ok(true),
                Err(_) if stop.load(Ordering::Relaxed) => Ok(false),
                Err(e) => Err(format!("could not download MAEST: {e:#}")),
            }));
        });
        if spawned.is_err() {
            self.maest_downloading = false;
        }
    }

    /// Turned off while the model is on its way: no more of it.
    fn stop_maest_download(&mut self) {
        if self.maest_downloading {
            self.maest_stop_download.store(true, Ordering::Relaxed);
            self.state.maest.download = None;
        }
    }

    fn fail(&mut self, e: anyhow::Error) {
        tracing::warn!("analysis cannot start: {e:#}");
        self.state.phase = Phase::Failed(format!("{e:#}"));
        self.failed_at = Some(Instant::now());
        self.publish();
    }

    /// Fetch the models that are missing, with progress.
    fn download_models(&mut self) -> anyhow::Result<()> {
        let dir = models_dir(&self.lib);
        std::fs::create_dir_all(&dir)?;
        let missing = models::missing(&dir);
        let total: u64 = missing.iter().map(|m| m.size).sum();
        let mut before = 0u64;
        for m in missing {
            self.state.phase = Phase::Downloading(before, total);
            self.publish();
            download_model(&self.http, &dir, m, &mut |got| {
                if let Phase::Downloading(old, _) = self.state.phase
                    && (before + got).saturating_sub(old) > 512 * 1024
                {
                    self.state.phase = Phase::Downloading(before + got, total);
                    let _ = self.tx.send(Event::State(Box::new(self.state.clone())));
                }
                true
            })?;
            before += m.size;
        }
        Ok(())
    }
}

/// Fetch one model into `dir`, checked against its SHA-256 before it is put in place.
/// `progress` answers whether to go on.
fn download_model(http: &Http, dir: &Path, m: &models::ModelFile, progress: &mut dyn FnMut(u64) -> bool) -> anyhow::Result<()> {
    let part = dir.join(format!("{}.part", m.file));
    tracing::info!("downloading {}", m.url);
    let r = http.download(m.url, &part, m.size + 1024, progress);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&part);
        return Err(e.context(format!("downloading {}", m.file)));
    }
    if !models::verify_file(&part, m) {
        let _ = std::fs::remove_file(&part);
        anyhow::bail!("{} did not match its checksum", m.file);
    }
    std::fs::rename(&part, dir.join(m.file))?;
    Ok(())
}

/// Tracks per minute from recent finish times (the last 3 minutes): those finished since the
/// first in the window, over at least 10 s (workers that started together also finish
/// together).
fn rate(finished: &mut VecDeque<Instant>) -> Option<f64> {
    while finished.front().is_some_and(|t| t.elapsed() > Duration::from_secs(180)) {
        finished.pop_front();
    }
    let span = finished.front().map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
    (finished.len() >= 3 && span >= 10.0).then(|| (finished.len() - 1) as f64 * 60.0 / span)
}

/// The processor's MAEST embeddings of the check windows, to hold the card's against. Computing
/// them takes several seconds and loads MAEST (0.35 GB), so they are kept in `cache`, tied to
/// the model file (size and modification time) and the MAEST version.
fn maest_reference(model: &Path, cache: &Path) -> anyhow::Result<Vec<f32>> {
    let md = std::fs::metadata(model)?;
    let mtime = md.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_nanos() as u64;
    let key = format!("maest {} {} {}\n", maest::VERSION, md.len(), mtime);
    let file = cache.join("maest-check.f32");
    if let Ok(b) = std::fs::read(&file)
        && let Some(rest) = b.strip_prefix(key.as_bytes())
        && rest.len() == 2 * maest::MAEST_DIM * 4
    {
        return Ok(rest.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect());
    }
    // A copy of its own, let go right after (the card does the real work).
    let w = maest_test_windows();
    let reference = maest::Maest::load(model)?.run(w.len() / maest::WINDOW, &w, &|| false)?;
    release_memory();
    let mut b = key.into_bytes();
    b.extend(reference.iter().flat_map(|x| x.to_le_bytes()));
    let tmp = file.with_extension("part");
    std::fs::create_dir_all(cache)?;
    std::fs::write(&tmp, &b)?;
    std::fs::rename(&tmp, &file)?;
    Ok(reference)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The speeds measured for docs/design.md (2,821 tracks), which the guess should land near.
    #[test]
    fn the_time_for_maest_is_guessed_from_the_first_pass() {
        let n = 2821.0;
        let hours = n / expected_maest(n / 28.0, false, 6) / 60.0;
        assert!((9.0..13.0).contains(&hours), "about 11 h on 6 threads, not {hours:.1}");
        let minutes = n / expected_maest(n / 4.5, true, 6);
        assert!((22.0..33.0).contains(&minutes), "27 min on the card, not {minutes:.0}");

        let counts = |total, done, failed| AnalysisCounts { total, done, failed };
        let mut st = AnalysisState { counts: counts(1000, 200, 10), ..AnalysisState::default() };
        st.maest.counts = counts(200, 90, 0);
        assert_eq!(st.maest_minutes(), None, "nothing to go by yet");
        // During the first pass: every readable track, not only those analysed so far.
        st.maest.expected = Some(10.0);
        assert_eq!(st.maest_minutes(), Some(90.0));
        // In its own pass: its own speed, as soon as there is one.
        st.maest.running = true;
        assert_eq!(st.maest_minutes(), Some(90.0));
        st.maest.per_minute = Some(30.0);
        assert_eq!(st.maest_minutes(), Some(30.0));
        st.maest.counts = counts(990, 980, 10);
        assert_eq!(st.maest_minutes(), None, "done");
    }

    #[test]
    fn the_helper_is_found_next_to_the_program_or_where_a_package_puts_it() {
        let root = std::env::temp_dir().join(format!("vinile-helper-test-{}", std::process::id()));
        let bin = root.join("usr/bin");
        std::fs::create_dir_all(&bin).unwrap();
        assert_eq!(super::helper_near(&bin), None);
        // Arch: /usr/lib/vinile/
        let arch = root.join("usr/lib/vinile/vinile-gpu");
        std::fs::create_dir_all(arch.parent().unwrap()).unwrap();
        std::fs::write(&arch, b"").unwrap();
        assert_eq!(super::helper_near(&bin).map(|p| p.canonicalize().unwrap()), Some(arch.canonicalize().unwrap()));
        // Fedora: /usr/libexec/vinile/, before Arch's place.
        let fedora = root.join("usr/libexec/vinile/vinile-gpu");
        std::fs::create_dir_all(fedora.parent().unwrap()).unwrap();
        std::fs::write(&fedora, b"").unwrap();
        assert_eq!(super::helper_near(&bin).map(|p| p.canonicalize().unwrap()), Some(fedora.canonicalize().unwrap()));
        // The build folder: next to the program, first.
        std::fs::write(bin.join("vinile-gpu"), b"").unwrap();
        assert_eq!(super::helper_near(&bin), Some(bin.join("vinile-gpu")));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
