//! The player: queue + decoders + transport + PipeWire output, driven by one control thread.
//!
//! Gapless: when the decoder of the audible track reaches its end, the next item is opened at
//! once and, if its format matches, its audio is appended to the same ring right after the last
//! frame of the current one. Nothing is inserted or dropped, so the device receives one
//! continuous, sample-exact stream. If the format differs (another sample rate or bit depth),
//! the ring is allowed to drain and the stream is reopened for the new format.
//!
//! The queue's "current" item is always the *audible* track: the queue advances when the audio
//! callback actually crosses into the next track, not when its decoding starts.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use crossbeam_channel::{Receiver, Sender, select};

use crate::decode::{DecodeError, Decoder, DecoderOptions, SourceInfo, StreamSpec};
use crate::output::{Output, OutputCmd, OutputConfig, OutputEvent, SinkInfo};
use crate::pcm::{self, Shared, Writer};
use crate::queue::{Queue, QueueItem, Repeat, Slot};

/// Seconds of audio buffered ahead of the device.
const RING_SECS: f64 = 3.0;
/// At most this much of it: 7.1 at 384 kHz still gets nearly all of [`RING_SECS`].
const RING_MAX: usize = 32 << 20;
/// "Previous" restarts the current track when it has played longer than this.
const PREVIOUS_RESTARTS_AFTER: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayState {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// Played to its end.
    Finished,
    /// The user pressed Next.
    Next,
    /// The user moved elsewhere (Previous, picked another track, a new context).
    Interrupted,
    /// Playback stopped (Stop, quit, or a failure).
    Stopped,
}

/// One playback of one track, reported when it stops being audible.
#[derive(Debug, Clone)]
pub struct PlayRecord {
    pub item: QueueItem,
    pub started_at: SystemTime,
    /// Seconds actually heard (seeking skips do not count).
    pub played_secs: f64,
    pub duration_secs: Option<f64>,
    /// Where in the track playback was when it ended (its length when it played to the end).
    pub position_secs: f64,
    pub end: EndReason,
    pub context_id: Option<String>,
}

/// Is what reaches the device exactly what the decoder produced?
#[derive(Debug, Clone, PartialEq)]
pub enum Fidelity {
    /// Nothing is playing, so there is nothing to judge yet.
    Unknown,
    BitPerfect,
    /// Not bit-perfect, with the reasons in plain words (for the tooltip).
    Altered(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputStatus {
    pub sink: Option<SinkInfo>,
    /// Clock rate of the graph while playing (0 when not running).
    pub graph_rate: u32,
    pub fidelity: Fidelity,
}

#[derive(Debug, Clone)]
pub enum PlayerEvent {
    /// The audible track changed (`None`: nothing is loaded any more).
    TrackChanged(Option<(QueueItem, SourceInfo)>),
    StateChanged(PlayState),
    /// A track stopped being audible: for play counts and scrobbling.
    Played(PlayRecord),
    QueueChanged,
    /// The position jumped (MPRIS `Seeked`).
    Seeked(f64),
    Output(OutputStatus),
    /// The sinks that can be chosen as output device.
    Devices(Vec<crate::output::OutputDevice>),
    /// A file could not be played; playback moved on.
    Error { item: Option<QueueItem>, message: String },
    /// The device being played to went away, and playback paused (`SetPauseOnLoss`).
    DeviceLost(crate::output::Loss),
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub state: PlayState,
    pub item: Option<QueueItem>,
    pub info: Option<SourceInfo>,
    pub position_secs: f64,
    pub output: Option<OutputStatus>,
}

/// Turns a track id into its current path when the stored path no longer exists (file moved).
pub type Resolver = Arc<dyn Fn(&QueueItem) -> Option<PathBuf> + Send + Sync>;
/// Linear gain for an item (ReplayGain), or `None` to leave its samples untouched.
pub type GainFn = Arc<dyn Fn(&QueueItem) -> Option<f32> + Send + Sync>;

#[derive(Default, Clone)]
pub struct PlayerConfig {
    pub output: OutputConfig,
    pub resolver: Option<Resolver>,
    pub gain: Option<GainFn>,
}

pub enum Command {
    PlayContext { context_id: Option<String>, items: Vec<QueueItem>, start: usize, shuffle: bool },
    PlayPause,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    Seek(f64),
    SeekBy(f64),
    PlayNext(Vec<QueueItem>),
    AddToQueue(Vec<QueueItem>),
    /// Take an upcoming item out of the queue.
    RemoveUpcoming(Slot),
    /// Move an upcoming item to an insertion point (counted before it is taken out).
    MoveUpcoming { from: Slot, to: Slot },
    ClearUpNext,
    /// Drop everything after "Next in queue".
    ClearContextUpcoming,
    /// Replace what a radio suggests next (the upcoming items it never got to).
    SetContextUpcoming(Vec<QueueItem>),
    /// Append to the end of the queue (a radio topping up what comes next).
    ExtendContext(Vec<QueueItem>),
    /// Play the current item again from its start (the queue panel's "Now playing").
    PlayCurrent,
    SetShuffle(bool),
    SetRepeat(Repeat),
    /// Jump to the "Next in queue" item at this index (nothing is reordered or taken out).
    PlayUpNext(usize),
    /// Jump to the n-th item after "Next in queue".
    PlayUpcoming(usize),
    /// Go back `n` items in what is shown before the current one (as Previous `n` times).
    PlayPlayed(usize),
    /// What to carry on with when the context runs out (context id and items), or nothing.
    SetThen(Option<(String, Vec<QueueItem>)>),
    /// Start what follows the context now, at its item `n`.
    PlayThen(usize),
    /// Play into this sink (`node.name`), or the system default (`None`).
    SetOutputDevice(Option<String>),
    /// Re-open the current track at the current position (after a ReplayGain change).
    Reopen,
    /// Device volume, perceptual scale 0..=1.
    SetVolume(f32),
    SetMute(bool),
    /// Pause at once when the device being played to goes away (unplugged, switched off).
    SetPauseOnLoss(bool),
    /// Load a saved queue, paused at `position` (the device is not touched until Play).
    Restore { queue: Box<Queue>, position: f64 },
    /// A file was replaced by a new version: queue items for `ids` become `to`.
    Remap { ids: Vec<i64>, to: QueueItem },
    Quit,
}

pub struct Player {
    cmd: Sender<Command>,
    events: Receiver<PlayerEvent>,
    status: Arc<Mutex<Status>>,
    queue: Arc<Mutex<Queue>>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    pub fn start(config: PlayerConfig) -> anyhow::Result<Player> {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let (out_tx, out_rx) = crossbeam_channel::unbounded();
        let output = Output::start(config.output.clone(), out_tx)?;
        let status = Arc::new(Mutex::new(Status::default()));
        let queue = Arc::new(Mutex::new(Queue::new()));
        let engine = Engine {
            queue: queue.clone(),
            status: status.clone(),
            events: ev_tx,
            output,
            resolver: config.resolver,
            gain: config.gain,
            transport: None,
            feed: FeedState::Idle,
            pending: Vec::new(),
            pending_off: 0,
            runs: HashMap::new(),
            announced: None,
            prefetched: None,
            last_switches: 0,
            state: PlayState::Stopped,
            next_token: 1,
            pending_mark: None,
            prepared: None,
            sink: None,
            graph_rate: 0,
            last_output: None,
        };
        let thread = std::thread::Builder::new()
            .name("vinile-player".into())
            .spawn(move || engine.run(cmd_rx, out_rx))?;
        Ok(Player { cmd: cmd_tx, events: ev_rx, status, queue, thread: Some(thread) })
    }

    pub fn send(&self, c: Command) {
        let _ = self.cmd.send(c);
    }

    pub fn events(&self) -> &Receiver<PlayerEvent> {
        &self.events
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// Read-only view of the queue (the player thread is the only writer).
    pub fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.cmd.send(Command::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ------------------------------------------------------------------------------------------------

struct Transport {
    writer: Writer,
    shared: Arc<Shared>,
    spec: StreamSpec,
}

struct Feed {
    token: u64,
    decoder: Decoder,
}

enum FeedState {
    /// Nothing to decode.
    Idle,
    /// Decoding this token's audio into the ring.
    Decoding(Feed),
    /// Token's audio is completely in the ring; the next one may be prefetched.
    Done(u64),
    /// Waiting for the ring to drain: at the end of the queue (`next: None`), before reopening
    /// the stream for a next track in another format (`next: Some`), or before stepping over a
    /// next item that could not be opened (`skip_broken`).
    Drain { after: u64, next: Option<Feed>, skip_broken: bool },
}

/// A token's track while it is buffered or audible.
struct Run {
    item: QueueItem,
    info: SourceInfo,
    started_at: Option<SystemTime>,
    context_id: Option<String>,
    /// Seconds heard before the stream was reopened (device or gain change).
    played_before: f64,
}

struct Engine {
    queue: Arc<Mutex<Queue>>,
    status: Arc<Mutex<Status>>,
    events: Sender<PlayerEvent>,
    output: Output,
    resolver: Option<Resolver>,
    gain: Option<GainFn>,
    transport: Option<Transport>,
    feed: FeedState,
    pending: Vec<u8>,
    pending_off: usize,
    runs: HashMap<u64, Run>,
    /// Token whose TrackChanged was sent last.
    announced: Option<u64>,
    /// Token prefetched for gapless playback and not audible yet, with its start byte.
    prefetched: Option<(u64, u64)>,
    last_switches: u64,
    state: PlayState,
    next_token: u64,
    /// (token, start byte, frames): report this position until the reader reaches the mark.
    pending_mark: Option<(u64, u64, u64)>,
    /// Restored or stopped-at item that is shown but not opened yet: (item, position secs).
    prepared: Option<(QueueItem, SourceInfo, f64)>,
    sink: Option<SinkInfo>,
    graph_rate: u32,
    last_output: Option<OutputStatus>,
}

impl Engine {
    fn run(mut self, cmds: Receiver<Command>, out: Receiver<OutputEvent>) {
        loop {
            let busy = self.has_feed_work();
            let timeout = if busy { Duration::ZERO } else if self.state == PlayState::Playing { Duration::from_millis(15) } else { Duration::from_millis(100) };
            select! {
                recv(cmds) -> c => match c {
                    Ok(Command::Quit) | Err(_) => break,
                    Ok(c) => self.handle(c),
                },
                recv(out) -> e => if let Ok(e) = e { self.on_output(e) },
                default(timeout) => {}
            }
            // Drain whatever else arrived, so a burst of commands is applied at once.
            while let Ok(c) = cmds.try_recv() {
                if matches!(c, Command::Quit) {
                    self.shutdown();
                    return;
                }
                self.handle(c);
            }
            while let Ok(e) = out.try_recv() {
                self.on_output(e);
            }
            self.pump();
            self.watch();
            self.publish_status();
        }
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.end_audible(EndReason::Stopped);
        self.output.send(OutputCmd::Close);
    }

    fn emit(&self, e: PlayerEvent) {
        let _ = self.events.send(e);
    }

    fn token(&mut self) -> u64 {
        let t = self.next_token;
        self.next_token += 1;
        t
    }

    fn audible_token(&self) -> Option<u64> {
        let t = self.transport.as_ref()?.shared.token.load(Acquire);
        (t != 0).then_some(t)
    }

    /// The track a seek or reopen applies to: the one just started (marked in the stream, not
    /// audible yet) if there is one, else the audible one. Right after a track is started the
    /// output still plays the old one for a moment, and that one is already gone.
    fn target_token(&self) -> Option<u64> {
        self.pending_mark.map(|m| m.0).filter(|t| self.runs.contains_key(t)).or(self.audible_token())
    }

    fn rate(&self) -> f64 {
        self.transport.as_ref().map(|t| t.spec.rate as f64).unwrap_or(44100.0)
    }

    fn position_secs(&self) -> f64 {
        if let Some((_, _, pos)) = &self.prepared {
            return *pos;
        }
        let Some(t) = &self.transport else { return 0.0 };
        let rate = t.spec.rate as f64;
        if let Some((tok, start, frames)) = self.pending_mark
            && (t.shared.token.load(Acquire) != tok || t.shared.read.load(Acquire) < start) {
                return frames as f64 / rate;
            }
        t.shared.position_frames.load(Acquire) as f64 / rate
    }

    // ---------------------------------------------------------------- commands

    fn handle(&mut self, c: Command) {
        match c {
            Command::PlayContext { context_id, items, start, shuffle } => {
                self.queue.lock().unwrap().set_context(context_id, items, start, shuffle);
                self.emit(PlayerEvent::QueueChanged);
                let item = self.queue.lock().unwrap().current().cloned();
                self.start_item(item, 0.0, EndReason::Interrupted);
            }
            Command::PlayPause => match self.state {
                PlayState::Playing => self.pause(),
                _ => self.play(),
            },
            Command::Play => self.play(),
            Command::Pause => self.pause(),
            Command::Stop => self.stop(),
            Command::Next => {
                let item = self.queue.lock().unwrap().advance();
                self.emit(PlayerEvent::QueueChanged);
                if item.is_some() {
                    self.start_item(item, 0.0, EndReason::Next);
                } else {
                    self.end_audible(EndReason::Next);
                    self.finish_queue();
                }
            }
            Command::Previous => {
                if self.position_secs() > PREVIOUS_RESTARTS_AFTER {
                    self.seek(0.0);
                    return;
                }
                let prev = self.queue.lock().unwrap().previous();
                match prev {
                    Some(item) => {
                        self.emit(PlayerEvent::QueueChanged);
                        self.start_item(Some(item), 0.0, EndReason::Interrupted);
                    }
                    None => self.seek(0.0),
                }
            }
            Command::Seek(s) => self.seek(s),
            Command::SeekBy(d) => {
                let p = self.position_secs();
                self.seek((p + d).max(0.0));
            }
            Command::PlayNext(items) => self.mutate_queue(|q| q.play_next(items)),
            Command::AddToQueue(items) => self.mutate_queue(|q| q.add_to_queue(items)),
            Command::RemoveUpcoming(slot) => self.mutate_queue(|q| {
                q.remove_upcoming(slot);
            }),
            Command::MoveUpcoming { from, to } => self.mutate_queue(|q| q.move_upcoming(from, to)),
            Command::ClearUpNext => self.mutate_queue(|q| q.clear_up_next()),
            Command::ClearContextUpcoming => self.mutate_queue(|q| q.clear_context_upcoming()),
            Command::SetContextUpcoming(items) => self.mutate_queue(|q| q.set_context_upcoming(items)),
            Command::ExtendContext(items) => self.mutate_queue(|q| q.extend_context(items)),
            Command::PlayCurrent => {
                let item = self.queue.lock().unwrap().current().cloned();
                match item {
                    Some(item) => self.start_item(Some(item), 0.0, EndReason::Interrupted),
                    None => self.play(),
                }
            }
            Command::SetShuffle(on) => self.mutate_queue(|q| q.set_shuffle(on)),
            Command::SetRepeat(r) => self.mutate_queue(|q| q.set_repeat(r)),
            Command::PlayUpNext(i) => {
                let item = self.queue.lock().unwrap().jump_up_next(i);
                self.emit(PlayerEvent::QueueChanged);
                if item.is_some() {
                    self.start_item(item, 0.0, EndReason::Interrupted);
                }
            }
            Command::PlayUpcoming(n) => {
                let item = self.queue.lock().unwrap().jump_context(n);
                self.emit(PlayerEvent::QueueChanged);
                if item.is_some() {
                    self.start_item(item, 0.0, EndReason::Interrupted);
                }
            }
            Command::PlayPlayed(n) => {
                let item = self.queue.lock().unwrap().back(n);
                self.emit(PlayerEvent::QueueChanged);
                if item.is_some() {
                    self.start_item(item, 0.0, EndReason::Interrupted);
                }
            }
            Command::SetThen(then) => self.mutate_queue(|q| q.set_then(then)),
            Command::Remap { ids, to } => self.mutate_queue(|q| q.remap(&ids, &to)),
            Command::PlayThen(n) => {
                let item = self.queue.lock().unwrap().play_then(n);
                self.emit(PlayerEvent::QueueChanged);
                if item.is_some() {
                    self.start_item(item, 0.0, EndReason::Interrupted);
                }
            }
            Command::SetOutputDevice(target) => {
                self.output.send(OutputCmd::SetTarget(target));
                self.reopen();
            }
            Command::Reopen => self.reopen(),
            Command::SetVolume(v) => self.output.send(OutputCmd::SetVolume(v)),
            Command::SetMute(m) => self.output.send(OutputCmd::SetMute(m)),
            Command::SetPauseOnLoss(on) => self.output.send(OutputCmd::PauseOnLoss(on)),
            Command::Restore { queue, position } => {
                self.stop_with(EndReason::Stopped);
                let current = queue.current().cloned();
                *self.queue.lock().unwrap() = *queue;
                self.emit(PlayerEvent::QueueChanged);
                if let Some(item) = current
                    && let Some((item, dec)) = self.open(item) {
                        let info = dec.info().clone();
                        self.prepared = Some((item.clone(), info.clone(), position));
                        self.set_state(PlayState::Paused);
                        self.emit(PlayerEvent::TrackChanged(Some((item, info))));
                    }
            }
            Command::Quit => {}
        }
    }

    fn mutate_queue(&mut self, f: impl FnOnce(&mut Queue)) {
        f(&mut self.queue.lock().unwrap());
        self.emit(PlayerEvent::QueueChanged);
        self.revalidate_prefetch();
    }

    /// After a queue change, make sure what is buffered after the audible track is still what
    /// the queue says comes next; if not, drop it (the right one is prefetched again).
    fn revalidate_prefetch(&mut self) {
        // The track just started counts, not the one the output still plays for a moment:
        // else a queue change right after a start (autoplay lining up its radio when the last
        // track starts) took the new track for an outdated prefetch, dropped it, and played
        // the next one instead.
        let Some(audible) = self.target_token() else { return };
        let want = self.queue.lock().unwrap().peek_auto();
        let ahead = match &self.feed {
            FeedState::Decoding(f) if f.token != audible => f.token,
            FeedState::Done(t) if *t != audible => *t,
            FeedState::Drain { next: Some(f), .. } => f.token,
            FeedState::Drain { next: None, .. } => {
                // The queue had run out (or the next item was broken); maybe it continues now.
                if want.is_some() {
                    self.feed = FeedState::Done(audible);
                }
                return;
            }
            // Nothing buffered after the audible track yet: the prefetch will read the new queue.
            _ => return,
        };
        if self.runs.get(&ahead).map(|r| &r.item) == want.as_ref() {
            return;
        }
        if let Some((tok, start)) = self.prefetched.take()
            && tok == ahead
                && let Some(t) = &mut self.transport {
                    t.writer.discard_from(start);
                }
        self.runs.remove(&ahead);
        self.pending.clear();
        self.pending_off = 0;
        self.feed = FeedState::Done(audible);
    }

    fn play(&mut self) {
        match self.state {
            PlayState::Playing => {}
            PlayState::Paused if self.prepared.is_none() && self.transport.is_some() => {
                self.output.send(OutputCmd::SetActive(true));
                self.set_state(PlayState::Playing);
            }
            _ => {
                if let Some((item, _, pos)) = self.prepared.take() {
                    self.start_item(Some(item), pos, EndReason::Stopped);
                    return;
                }
                // Stopped: resume the queue from its current item, or from the start.
                let item = {
                    let mut q = self.queue.lock().unwrap();
                    match q.current().cloned() {
                        Some(i) => Some(i),
                        None if !q.is_empty() => {
                            q.restart();
                            q.advance()
                        }
                        None => None,
                    }
                };
                self.emit(PlayerEvent::QueueChanged);
                self.start_item(item, 0.0, EndReason::Stopped);
            }
        }
    }

    fn pause(&mut self) {
        if self.state == PlayState::Playing {
            self.output.send(OutputCmd::SetActive(false));
            self.set_state(PlayState::Paused);
        }
    }

    fn stop(&mut self) {
        self.stop_with(EndReason::Stopped);
    }

    fn stop_with(&mut self, reason: EndReason) {
        // Keep the current item loaded (shown, playable again from the start).
        let shown = self.audible_token().and_then(|t| self.runs.get(&t)).map(|r| (r.item.clone(), r.info.clone()));
        self.end_audible(reason);
        self.close_transport();
        if let Some((item, info)) = shown
            && reason == EndReason::Stopped {
                self.prepared = Some((item, info, 0.0));
            }
        if self.prepared.is_none() {
            self.announce(None);
        }
        self.set_state(PlayState::Stopped);
    }

    /// The queue ran out: stop, and get ready to play the context again from its start.
    fn finish_queue(&mut self) {
        self.close_transport();
        let first = {
            let mut q = self.queue.lock().unwrap();
            q.restart();
            let first = q.peek_next();
            if first.is_some() {
                q.advance();
            }
            first
        };
        self.emit(PlayerEvent::QueueChanged);
        self.prepared = None;
        if let Some((item, dec)) = first.and_then(|i| self.open(i)) {
            let info = dec.info().clone();
            self.prepared = Some((item.clone(), info.clone(), 0.0));
            self.announced = None;
            self.emit(PlayerEvent::TrackChanged(Some((item, info))));
        } else {
            self.announce(None);
        }
        self.set_state(PlayState::Stopped);
    }

    fn close_transport(&mut self) {
        self.output.send(OutputCmd::Close);
        self.transport = None;
        self.feed = FeedState::Idle;
        self.runs.clear();
        self.pending.clear();
        self.pending_off = 0;
        self.prefetched = None;
        self.pending_mark = None;
        self.last_switches = 0;
    }

    fn set_state(&mut self, s: PlayState) {
        if self.state != s {
            self.state = s;
            self.emit(PlayerEvent::StateChanged(s));
        }
    }

    fn announce(&mut self, token: Option<u64>) {
        if self.announced == token && token.is_some() {
            return;
        }
        self.announced = token;
        let payload = token.and_then(|t| self.runs.get(&t)).map(|r| (r.item.clone(), r.info.clone()));
        self.emit(PlayerEvent::TrackChanged(payload));
    }

    /// Report the end of the audible track (user action or stop).
    fn end_audible(&mut self, reason: EndReason) {
        let Some(t) = &self.transport else { return };
        let tok = t.shared.token.load(Acquire);
        let played = t.shared.played_frames.load(Acquire) as f64 / t.spec.rate as f64;
        let at = self.position_secs();
        if let Some(run) = self.runs.remove(&tok) {
            self.report(run, played, reason, Some(at));
        }
    }

    /// `at`: where playback stopped (`None`: it played to the end).
    fn report(&self, run: Run, played_secs: f64, end: EndReason, at: Option<f64>) {
        let Some(started_at) = run.started_at else { return };
        let duration = run.info.duration_secs();
        self.emit(PlayerEvent::Played(PlayRecord {
            duration_secs: duration,
            position_secs: at.or(duration).unwrap_or(played_secs),
            item: run.item,
            started_at,
            played_secs: played_secs + run.played_before,
            end,
            context_id: run.context_id,
        }));
    }

    fn decoder_options(&self, item: &QueueItem) -> DecoderOptions {
        DecoderOptions { gain: self.gain.as_ref().and_then(|g| g(item)), ..Default::default() }
    }

    /// Open a decoder, following a moved file through the resolver.
    fn open(&mut self, mut item: QueueItem) -> Option<(QueueItem, Decoder)> {
        match Decoder::open(&item.path, self.decoder_options(&item)) {
            Ok(d) => Some((item, d)),
            Err(DecodeError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(p) = self.resolver.as_ref().and_then(|r| r(&item)) {
                    item.path = p;
                    if let Ok(d) = Decoder::open(&item.path, self.decoder_options(&item)) {
                        return Some((item, d));
                    }
                }
                self.emit(PlayerEvent::Error { item: Some(item), message: "The file is missing".into() });
                None
            }
            Err(e) => {
                self.emit(PlayerEvent::Error { item: Some(item), message: format!("Could not play this file: {e}") });
                None
            }
        }
    }

    /// Start `item` now (user action), dropping whatever is buffered.
    fn start_item(&mut self, item: Option<QueueItem>, at_secs: f64, reason: EndReason) {
        self.end_audible(reason);
        self.prepared = None;
        let mut item = item;
        let mut attempts = 0;
        let (item, mut dec) = loop {
            let Some(it) = item.take() else {
                self.close_transport();
                self.announce(None);
                self.set_state(PlayState::Stopped);
                return;
            };
            if let Some(ok) = self.open(it) {
                break ok;
            }
            attempts += 1;
            if attempts >= 20 {
                self.close_transport();
                self.announce(None);
                self.set_state(PlayState::Stopped);
                return;
            }
            item = self.queue.lock().unwrap().advance();
            self.emit(PlayerEvent::QueueChanged);
        };
        let mut offset = 0;
        if at_secs > 0.0 {
            offset = dec.seek(at_secs).unwrap_or(0);
        }
        let spec = dec.info().spec;
        let token = self.token();
        self.pending.clear();
        self.pending_off = 0;
        self.prefetched = None;
        self.runs.clear();
        self.ensure_transport(spec, true);
        let t = self.transport.as_mut().unwrap();
        let start = t.writer.written();
        t.writer.mark(token, offset);
        self.pending_mark = Some((token, start, offset));
        let context_id = self.queue.lock().unwrap().context_id.clone();
        self.runs.insert(
            token,
            Run { item, info: dec.info().clone(), started_at: Some(SystemTime::now()), context_id, played_before: 0.0 },
        );
        self.feed = FeedState::Decoding(Feed { token, decoder: dec });
        self.announce(Some(token));
        if self.state != PlayState::Playing {
            self.output.send(OutputCmd::SetActive(true));
            self.set_state(PlayState::Playing);
        }
    }

    /// Make sure a transport for `spec` exists. `flush`: drop what the current one holds.
    fn ensure_transport(&mut self, spec: StreamSpec, flush: bool) {
        if let Some(t) = &mut self.transport
            && t.spec == spec {
                if flush {
                    t.writer.discard_all();
                }
                return;
            }
        let frame_bytes = spec.frame_bytes();
        let cap = ((spec.rate as f64 * RING_SECS) as usize * frame_bytes).next_power_of_two().min(RING_MAX);
        let (writer, reader, shared) = pcm::transport(cap, frame_bytes as u32);
        self.output.send(OutputCmd::Open { spec, reader });
        self.transport = Some(Transport { writer, shared, spec });
        self.last_switches = 0;
    }

    /// Re-open the audible track at its current position in a new stream: the device target or
    /// the gain changed. The track keeps its play-time accounting.
    fn reopen(&mut self) {
        if let Some((item, _, pos)) = self.prepared.take() {
            // Not opened yet: just refresh what will be opened.
            if let Some((item, dec)) = self.open(item) {
                self.prepared = Some((item, dec.info().clone(), pos));
            }
            return;
        }
        let Some(tok) = self.target_token() else { return };
        let Some(t) = &self.transport else { return };
        let heard = t.shared.played_frames.load(Acquire) as f64 / t.spec.rate as f64;
        let pos = self.position_secs();
        let Some(mut run) = self.runs.remove(&tok) else { return };
        let Ok(mut dec) = Decoder::open(&run.item.path, self.decoder_options(&run.item)) else {
            self.runs.insert(tok, run);
            return;
        };
        let offset = dec.seek(pos).unwrap_or(0);
        run.played_before += heard;
        run.info = dec.info().clone();
        let spec = run.info.spec;
        self.close_transport();
        self.runs.insert(tok, run);
        self.ensure_transport(spec, true);
        let t = self.transport.as_mut().unwrap();
        let start = t.writer.written();
        t.writer.mark(tok, offset);
        self.pending_mark = Some((tok, start, offset));
        self.feed = FeedState::Decoding(Feed { token: tok, decoder: dec });
        if self.state != PlayState::Playing {
            self.output.send(OutputCmd::SetActive(false));
        }
        // Same token: no TrackChanged, but the stream details (gain) changed.
        self.announced = None;
        self.announce(Some(tok));
    }

    fn seek(&mut self, secs: f64) {
        if let Some((_, info, pos)) = &mut self.prepared {
            let max = info.duration_secs().unwrap_or(f64::MAX);
            *pos = secs.clamp(0.0, max);
            let p = *pos;
            self.emit(PlayerEvent::Seeked(p));
            return;
        }
        let Some(audible) = self.target_token() else { return };
        let Some(run) = self.runs.get(&audible) else { return };
        if let Some(d) = run.info.duration_secs()
            && secs >= d - 0.05 {
                // Seeking to the very end = finish the track.
                let item = self.queue.lock().unwrap().advance_auto();
                self.emit(PlayerEvent::QueueChanged);
                self.start_item(item, 0.0, EndReason::Finished);
                return;
            }
        // Reuse the decoder if it is still on the audible track, else reopen the file.
        let feed = match std::mem::replace(&mut self.feed, FeedState::Idle) {
            FeedState::Decoding(f) if f.token == audible => Some(f),
            _ => None,
        };
        let mut feed = match feed {
            Some(f) => f,
            None => {
                let item = run.item.clone();
                match Decoder::open(&item.path, self.decoder_options(&item)) {
                    Ok(decoder) => Feed { token: audible, decoder },
                    Err(e) => {
                        self.emit(PlayerEvent::Error { item: Some(item), message: format!("Could not seek: {e}") });
                        return;
                    }
                }
            }
        };
        let offset = match feed.decoder.seek(secs) {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!("seek failed: {e}");
                0
            }
        };
        // Drop everything buffered (including a prefetched next track).
        if let Some((tok, _)) = self.prefetched.take() {
            self.runs.remove(&tok);
        }
        self.runs.retain(|t, _| *t == audible);
        self.pending.clear();
        self.pending_off = 0;
        let t = self.transport.as_mut().unwrap();
        t.writer.discard_all();
        let start = t.writer.written();
        t.writer.mark(audible, offset);
        self.pending_mark = Some((audible, start, offset));
        self.feed = FeedState::Decoding(feed);
        self.emit(PlayerEvent::Seeked(offset as f64 / self.rate()));
    }

    // ---------------------------------------------------------------- feeding

    fn has_feed_work(&self) -> bool {
        let Some(t) = &self.transport else { return false };
        let has_data = self.pending_off < self.pending.len() || matches!(self.feed, FeedState::Decoding(_));
        has_data && t.writer.space() >= 4096
    }

    /// Decode and write as much as fits right now.
    fn pump(&mut self) {
        for _ in 0..64 {
            // 1. Flush decoded bytes.
            if self.pending_off < self.pending.len() {
                let Some(t) = &mut self.transport else { return };
                let n = t.writer.try_write(&self.pending[self.pending_off..]);
                self.pending_off += n;
                if self.pending_off < self.pending.len() {
                    return; // ring full
                }
                self.pending.clear();
                self.pending_off = 0;
            }
            // 2. Decode the next block, or move on to the next track.
            let done_tok = match &mut self.feed {
                FeedState::Decoding(f) => match f.decoder.next_block(&mut self.pending) {
                    Ok(Some(_)) => continue,
                    Ok(None) => f.token,
                    Err(e) => {
                        let tok = f.token;
                        let item = self.runs.get(&tok).map(|r| r.item.clone());
                        self.emit(PlayerEvent::Error { item, message: format!("Playback error: {e}") });
                        tok
                    }
                },
                FeedState::Done(tok) => *tok,
                FeedState::Idle | FeedState::Drain { .. } => return,
            };
            self.feed = FeedState::Done(done_tok);
            // Prefetch only one track ahead of the audible one.
            let audible = self.target_token();
            if audible != Some(done_tok) {
                return;
            }
            self.prefetch_after(done_tok);
            if !matches!(self.feed, FeedState::Decoding(_)) {
                return;
            }
        }
    }

    fn prefetch_after(&mut self, tok: u64) {
        let (next, context_id) = {
            let q = self.queue.lock().unwrap();
            (q.peek_auto(), q.peek_auto_context())
        };
        let Some(item) = next else {
            // End of the queue: let the ring play out.
            if let Some(t) = &mut self.transport {
                t.writer.end();
            }
            self.feed = FeedState::Drain { after: tok, next: None, skip_broken: false };
            return;
        };
        let Some((item, dec)) = self.open(item) else {
            // Unplayable: let the audible track finish, then step over it.
            if let Some(t) = &mut self.transport {
                t.writer.end();
            }
            self.feed = FeedState::Drain { after: tok, next: None, skip_broken: true };
            return;
        };
        let token = self.token();
        let spec = dec.info().spec;
        self.runs.insert(token, Run { item, info: dec.info().clone(), started_at: None, context_id, played_before: 0.0 });
        let t = self.transport.as_mut().unwrap();
        if t.spec == spec {
            // Same format: append right after the last frame of the audible track (gapless).
            let start = t.writer.written();
            t.writer.mark(token, 0);
            self.prefetched = Some((token, start));
            self.feed = FeedState::Decoding(Feed { token, decoder: dec });
        } else {
            t.writer.end();
            self.feed = FeedState::Drain { after: tok, next: Some(Feed { token, decoder: dec }), skip_broken: false };
        }
    }

    // ---------------------------------------------------------------- watching the audio side

    fn watch(&mut self) {
        let Some((shared, rate)) = self.transport.as_ref().map(|t| (t.shared.clone(), t.spec.rate as f64)) else {
            return;
        };
        let switches = shared.switches.load(Acquire);
        if switches != self.last_switches {
            self.last_switches = switches;
            let now_tok = shared.token.load(Acquire);
            let prev_tok = shared.prev_token.load(Acquire);
            let prev_played = shared.prev_played_frames.load(Acquire) as f64 / rate;
            if prev_tok != 0 && prev_tok != now_tok
                && let Some(run) = self.runs.remove(&prev_tok) {
                    self.report(run, prev_played, EndReason::Finished, None);
                }
            if self.prefetched.is_some_and(|(p, _)| p == now_tok) {
                // Natural transition into the prefetched track.
                self.prefetched = None;
                let advanced = self.queue.lock().unwrap().advance_auto();
                if advanced.as_ref() != self.runs.get(&now_tok).map(|r| &r.item) {
                    tracing::warn!("queue and audio disagree on the next track");
                }
                self.emit(PlayerEvent::QueueChanged);
            }
            if let Some(run) = self.runs.get_mut(&now_tok) {
                run.started_at.get_or_insert_with(SystemTime::now);
            }
            self.announce(Some(now_tok));
        }
        if let Some((tok, start, _)) = self.pending_mark
            && shared.token.load(Acquire) == tok && shared.read.load(Acquire) >= start {
                self.pending_mark = None;
            }

        // The ring ran dry at a planned end.
        if !shared.drained.load(Acquire) || !matches!(self.feed, FeedState::Drain { .. }) {
            return;
        }
        let FeedState::Drain { after, next, skip_broken } = std::mem::replace(&mut self.feed, FeedState::Idle) else {
            unreachable!()
        };
        let played = shared.played_frames.load(Acquire) as f64 / rate;
        if let Some(run) = self.runs.remove(&after) {
            self.report(run, played, EndReason::Finished, None);
        }
        match next {
            Some(feed) => {
                // Format change: reopen the stream for the next track.
                let advanced = self.queue.lock().unwrap().advance_auto();
                if advanced.as_ref() != self.runs.get(&feed.token).map(|r| &r.item) {
                    tracing::warn!("queue and audio disagree on the next track");
                }
                self.emit(PlayerEvent::QueueChanged);
                let spec = feed.decoder.info().spec;
                self.ensure_transport(spec, true);
                let t = self.transport.as_mut().unwrap();
                let start = t.writer.written();
                t.writer.mark(feed.token, 0);
                self.pending_mark = Some((feed.token, start, 0));
                if let Some(run) = self.runs.get_mut(&feed.token) {
                    run.started_at = Some(SystemTime::now());
                }
                let tok = feed.token;
                self.feed = FeedState::Decoding(feed);
                self.announce(Some(tok));
            }
            None if skip_broken => {
                // Step onto the broken item, then past it (start_item skips further failures).
                let item = {
                    let mut q = self.queue.lock().unwrap();
                    q.advance_auto();
                    q.advance_auto()
                };
                self.emit(PlayerEvent::QueueChanged);
                match item {
                    Some(i) => self.start_item(Some(i), 0.0, EndReason::Finished),
                    None => self.finish_queue(),
                }
            }
            None => self.finish_queue(),
        }
    }

    fn on_output(&mut self, e: OutputEvent) {
        match e {
            OutputEvent::Sink(s) => self.sink = s,
            OutputEvent::GraphRate(r) => self.graph_rate = r,
            OutputEvent::Devices(d) => {
                self.emit(PlayerEvent::Devices(d));
                return;
            }
            OutputEvent::Error(msg) => {
                self.emit(PlayerEvent::Error { item: None, message: format!("Audio output: {msg}") });
                return;
            }
            OutputEvent::Lost(loss) => {
                // The output already stopped the stream; catch up.
                self.pause();
                self.emit(PlayerEvent::DeviceLost(loss));
                return;
            }
        }
        self.publish_output();
    }

    fn publish_output(&mut self) {
        let info = self.audible_token().and_then(|t| self.runs.get(&t)).map(|r| r.info.clone());
        let st = OutputStatus {
            sink: self.sink.clone(),
            graph_rate: self.graph_rate,
            fidelity: fidelity(info.as_ref(), self.sink.as_ref(), self.graph_rate, self.state),
        };
        if self.last_output.as_ref() != Some(&st) {
            self.last_output = Some(st.clone());
            self.emit(PlayerEvent::Output(st));
        }
    }

    fn publish_status(&mut self) {
        self.publish_output();
        let (item, info) = match &self.prepared {
            Some((i, info, _)) => (Some(i.clone()), Some(info.clone())),
            None => {
                let tok = self.pending_mark.map(|m| m.0).filter(|_| self.audible_token().is_none()).or(self.audible_token());
                match tok.and_then(|t| self.runs.get(&t)) {
                    Some(r) => (Some(r.item.clone()), Some(r.info.clone())),
                    None => (None, None),
                }
            }
        };
        let s = Status {
            state: self.state,
            item,
            info,
            position_secs: self.position_secs(),
            output: self.last_output.clone(),
        };
        *self.status.lock().unwrap() = s;
    }
}

/// Decide whether the device receives exactly the decoded samples, and if not, why.
pub fn fidelity(info: Option<&SourceInfo>, sink: Option<&SinkInfo>, graph_rate: u32, state: PlayState) -> Fidelity {
    let (Some(info), Some(sink)) = (info, sink) else { return Fidelity::Unknown };
    if state != PlayState::Playing || graph_rate == 0 {
        return Fidelity::Unknown;
    }
    let mut why = Vec::new();
    if sink.bluetooth {
        why.push("Bluetooth re-encodes the audio".to_string());
    } else if !sink.hardware {
        why.push("A filter or virtual device (e.g. EasyEffects) is in the path".to_string());
    }
    if graph_rate != info.spec.rate {
        why.push(format!(
            "The device runs at {} while the file is {} (resampled)",
            khz(graph_rate),
            khz(info.spec.rate)
        ));
    }
    if sink.software_volume {
        why.push("The device volume is applied in software".to_string());
    }
    if let Some(db) = info.gain_db {
        why.push(format!("ReplayGain changes the level ({db:+.1} dB)"));
    }
    if let Some(f) = &sink.format {
        if f.channels != info.spec.channels as u32 {
            why.push(format!("{}-channel audio is mixed to {} channels", info.spec.channels, f.channels));
        }
        if let (Some(src), Some(dev)) = (info.bits_per_sample, f.bits)
            && dev < src {
                why.push(format!("The device takes {dev}-bit samples, the file has {src}-bit"));
            }
    }
    if why.is_empty() { Fidelity::BitPerfect } else { Fidelity::Altered(why) }
}

pub fn khz(rate: u32) -> String {
    if rate.is_multiple_of(1000) { format!("{} kHz", rate / 1000) } else { format!("{:.1} kHz", rate as f64 / 1000.0) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::PcmFormat;
    use crate::output::DeviceFormat;

    fn flac24() -> SourceInfo {
        SourceInfo {
            codec: "FLAC",
            lossless: true,
            bits_per_sample: Some(24),
            spec: StreamSpec { rate: 96000, channels: 2, format: PcmFormat::S32 },
            total_frames: Some(96000 * 200),
            trim_start: 0,
            trim_end: 0,
            gain_db: None,
        }
    }

    fn card() -> SinkInfo {
        SinkInfo {
            node_id: 1,
            name: "alsa_output.x".into(),
            description: "DAC".into(),
            volume: 0.5,
            mute: false,
            software_volume: false,
            hardware: true,
            bluetooth: false,
            format: Some(DeviceFormat { rate: 96000, channels: 2, bits: Some(32) }),
            volume_control: true,
        }
    }

    #[test]
    fn bit_perfect_only_when_nothing_alters_the_samples() {
        let (i, s) = (flac24(), card());
        assert_eq!(fidelity(Some(&i), Some(&s), 96000, PlayState::Playing), Fidelity::BitPerfect);
        // Not judged while paused or before the stream runs.
        assert_eq!(fidelity(Some(&i), Some(&s), 96000, PlayState::Paused), Fidelity::Unknown);
        assert_eq!(fidelity(Some(&i), Some(&s), 0, PlayState::Playing), Fidelity::Unknown);
        let reasons = |s: &SinkInfo, rate| match fidelity(Some(&i), Some(s), rate, PlayState::Playing) {
            Fidelity::Altered(r) => r,
            other => panic!("{other:?}"),
        };
        assert!(reasons(&s, 48000)[0].contains("runs at 48 kHz while the file is 96 kHz"));
        assert!(reasons(&SinkInfo { software_volume: true, ..card() }, 96000)[0].contains("software"));
        assert!(reasons(&SinkInfo { hardware: false, ..card() }, 96000)[0].contains("filter"));
        assert!(reasons(&SinkInfo { bluetooth: true, ..card() }, 96000)[0].contains("Bluetooth"));
        let s16 = SinkInfo { format: Some(DeviceFormat { rate: 96000, channels: 2, bits: Some(16) }), ..card() };
        assert!(reasons(&s16, 96000)[0].contains("16-bit"));
        // The hardware volume does not alter samples.
        assert_eq!(fidelity(Some(&i), Some(&SinkInfo { volume: 0.1, ..card() }), 96000, PlayState::Playing), Fidelity::BitPerfect);
        assert_eq!(khz(44100), "44.1 kHz");
    }
}
