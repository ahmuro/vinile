//! PCM transport between the decoder thread and the real-time audio callback.
//!
//! One lock-free byte ring carries the audio of consecutive tracks back to back (that is what
//! makes playback gapless). Two small side queues carry:
//!
//! * **marks**: "track `token` starts at byte X, at frame F of that track", so the real-time
//!   side knows exactly which track is audible and its position;
//! * **discards**: "skip bytes [from, to)", which makes seeking, skipping and replacing a
//!   prefetched track instant without locks: already-buffered audio is simply not played.
//!
//! Offsets are absolute byte counts since the transport was created, so both sides can reason
//! about positions without sharing anything but atomics.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub start: u64,
    pub token: u64,
    /// Track position (in frames) of the first frame after the mark.
    pub offset_frames: u64,
}

/// State visible to both sides and to the control thread.
#[derive(Debug, Default)]
pub struct Shared {
    pub written: AtomicU64,
    pub read: AtomicU64,
    /// Token of the audible track (0 = none yet).
    pub token: AtomicU64,
    /// Track position (frames) of the last frame handed to the audio server.
    pub position_frames: AtomicU64,
    /// Frames actually played in the current mark (for play counting; excludes skipped audio).
    pub played_frames: AtomicU64,
    /// The previous token and how many frames of it were played, published on a switch.
    pub prev_token: AtomicU64,
    pub prev_played_frames: AtomicU64,
    /// Incremented on every mark switch (the control thread polls it).
    pub switches: AtomicU64,
    /// Byte offset where the stream ends (u64::MAX = more to come).
    pub eos_at: AtomicU64,
    pub drained: AtomicBool,
    pub underruns: AtomicU64,
    pub frame_bytes: AtomicU32,
}

pub fn transport(capacity: usize, frame_bytes: u32) -> (Writer, Reader, Arc<Shared>) {
    let (prod, cons) = RingBuffer::<u8>::new(capacity);
    let (mprod, mcons) = RingBuffer::<Mark>::new(64);
    let (dprod, dcons) = RingBuffer::<(u64, u64)>::new(64);
    let shared = Arc::new(Shared::default());
    shared.eos_at.store(u64::MAX, SeqCst);
    shared.frame_bytes.store(frame_bytes, SeqCst);
    (
        Writer { prod, marks: mprod, discards: dprod, written: 0, shared: shared.clone(), marks_written: Vec::new() },
        Reader {
            cons,
            marks: mcons,
            discards: dcons,
            read: 0,
            next_mark: None,
            discard: None,
            current: None,
            shared: shared.clone(),
        },
        shared,
    )
}

pub struct Writer {
    prod: Producer<u8>,
    marks: Producer<Mark>,
    discards: Producer<(u64, u64)>,
    written: u64,
    shared: Arc<Shared>,
    /// Marks written so far that might still be discarded (token → start).
    marks_written: Vec<(u64, u64)>,
}

impl Writer {
    pub fn written(&self) -> u64 {
        self.written
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// Start a new track at the current write position.
    pub fn mark(&mut self, token: u64, offset_frames: u64) {
        let m = Mark { start: self.written, token, offset_frames };
        while self.marks.push(m).is_err() {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.marks_written.push((token, self.written));
        if self.marks_written.len() > 32 {
            self.marks_written.remove(0);
        }
        self.shared.eos_at.store(u64::MAX, SeqCst);
        self.shared.drained.store(false, SeqCst);
    }

    /// Byte offset where `token`'s audio starts, if it was written.
    pub fn mark_start(&self, token: u64) -> Option<u64> {
        self.marks_written.iter().rev().find(|(t, _)| *t == token).map(|(_, s)| *s)
    }

    fn push_discard(&mut self, from: u64) {
        let r = (from, self.written);
        if r.0 >= r.1 {
            return;
        }
        while self.discards.push(r).is_err() {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Drop everything written so far that has not been played (seek, skip, stop).
    pub fn discard_all(&mut self) {
        self.push_discard(0);
    }

    /// Drop everything written from `from` on (replacing a prefetched next track).
    pub fn discard_from(&mut self, from: u64) {
        self.push_discard(from);
    }

    /// Write as much of `data` as fits right now; returns the number of bytes written.
    pub fn try_write(&mut self, data: &[u8]) -> usize {
        let n = self.prod.slots().min(data.len());
        if n == 0 {
            return 0;
        }
        let mut chunk = self.prod.write_chunk_uninit(n).expect("slots checked");
        let (a, b) = chunk.as_mut_slices();
        let la = a.len();
        for (d, s) in a.iter_mut().zip(&data[..la]) {
            d.write(*s);
        }
        for (d, s) in b.iter_mut().zip(&data[la..n]) {
            d.write(*s);
        }
        // SAFETY: every slot of the chunk was initialised above.
        unsafe { chunk.commit_all() };
        self.written += n as u64;
        self.shared.written.store(self.written, Release);
        n
    }

    /// Free space in bytes.
    pub fn space(&self) -> usize {
        self.prod.slots()
    }

    /// Write all of `data`, waiting for space. Returns false if `cancel` asked to stop early.
    pub fn write(&mut self, data: &[u8], mut cancel: impl FnMut() -> bool) -> bool {
        let mut off = 0;
        while off < data.len() {
            let n = self.prod.slots().min(data.len() - off);
            if n == 0 {
                if cancel() {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let mut chunk = self.prod.write_chunk_uninit(n).expect("slots checked");
            let (a, b) = chunk.as_mut_slices();
            let la = a.len();
            for (d, s) in a.iter_mut().zip(&data[off..off + la]) {
                d.write(*s);
            }
            for (d, s) in b.iter_mut().zip(&data[off + la..off + n]) {
                d.write(*s);
            }
            // SAFETY: every slot of the chunk was initialised above.
            unsafe { chunk.commit_all() };
            off += n;
            self.written += n as u64;
            self.shared.written.store(self.written, Release);
        }
        true
    }

    /// No more audio after what has been written (end of queue).
    pub fn end(&mut self) {
        self.shared.eos_at.store(self.written, SeqCst);
    }

    /// Everything written has been played (or skipped).
    pub fn is_drained(&self) -> bool {
        self.shared.read.load(Acquire) >= self.written
    }

    /// Change the frame size (after a format change, once drained).
    pub fn set_frame_bytes(&self, fb: u32) {
        self.shared.frame_bytes.store(fb, SeqCst);
    }
}

pub struct Reader {
    cons: Consumer<u8>,
    marks: Consumer<Mark>,
    discards: Consumer<(u64, u64)>,
    read: u64,
    next_mark: Option<Mark>,
    discard: Option<(u64, u64)>,
    current: Option<Mark>,
    shared: Arc<Shared>,
}

impl Reader {
    /// Fill `out` with audio (silence where none is available). Real-time safe: no locks, no
    /// allocation. Returns the number of bytes of real audio written.
    pub fn fill(&mut self, out: &mut [u8]) -> usize {
        let fb = self.shared.frame_bytes.load(Relaxed).max(1) as usize;
        let want = out.len() / fb * fb;
        let mut done = 0;
        let mut guard = 0;
        while done < want && guard < 64 {
            guard += 1;
            // 1. Skip discarded ranges.
            if self.discard.is_none() {
                self.discard = self.discards.pop().ok();
            }
            if let Some((from, to)) = self.discard {
                if to <= self.read {
                    self.discard = None;
                    continue;
                }
                if from <= self.read {
                    let avail = self.cons.slots() as u64;
                    let skip = (to - self.read).min(avail) as usize;
                    if skip > 0 {
                        self.cons.read_chunk(skip).expect("slots checked").commit_all();
                        self.read += skip as u64;
                        self.shared.read.store(self.read, Release);
                    }
                    // Marks inside the discarded range will never become audible.
                    while let Some(m) = self.peek_mark() {
                        if (m.start < self.read || (m.start < to && m.start >= from))
                            && (self.read >= to || m.start < self.read) {
                                self.next_mark = None;
                                continue;
                            }
                        break;
                    }
                    if self.read < to {
                        break; // the rest of the range has not been written yet
                    }
                    self.discard = None;
                    continue;
                }
            }
            // 2. Activate a mark that starts here.
            if let Some(m) = self.peek_mark()
                && m.start <= self.read {
                    self.switch_to(m);
                    self.next_mark = None;
                    continue;
                }
            // 3. Copy audio up to the next boundary (mark or discard start).
            let mut limit = (want - done) as u64;
            if let Some(m) = self.next_mark {
                limit = limit.min(m.start - self.read);
            }
            if let Some((from, _)) = self.discard
                && from > self.read {
                    limit = limit.min(from - self.read);
                }
            let avail = self.cons.slots() as u64;
            let n = (limit.min(avail) as usize) / fb * fb;
            if n == 0 {
                break;
            }
            let chunk = self.cons.read_chunk(n).expect("slots checked");
            let (a, b) = chunk.as_slices();
            out[done..done + a.len()].copy_from_slice(a);
            out[done + a.len()..done + a.len() + b.len()].copy_from_slice(b);
            chunk.commit_all();
            done += n;
            self.read += n as u64;
            self.shared.read.store(self.read, Release);
            let frames = (n / fb) as u64;
            if self.current.is_some() {
                self.shared.position_frames.fetch_add(frames, Relaxed);
                self.shared.played_frames.fetch_add(frames, Relaxed);
            }
        }
        if done < want {
            out[done..want].fill(0);
            let eos = self.shared.eos_at.load(Acquire);
            if self.read >= eos {
                self.shared.drained.store(true, Release);
            } else if self.current.is_some() {
                self.shared.underruns.fetch_add(1, Relaxed);
            }
        }
        done
    }

    fn peek_mark(&mut self) -> Option<Mark> {
        if self.next_mark.is_none() {
            self.next_mark = self.marks.pop().ok();
        }
        self.next_mark
    }

    fn switch_to(&mut self, m: Mark) {
        let s = &self.shared;
        let prev_token = s.token.load(Relaxed);
        if self.current.is_some() && prev_token == m.token {
            // A seek within the same track: the position jumps, play-time accounting continues.
            s.position_frames.store(m.offset_frames, Relaxed);
            self.current = Some(m);
            return;
        }
        let prev_played = s.played_frames.load(Relaxed);
        s.prev_token.store(prev_token, Relaxed);
        s.prev_played_frames.store(prev_played, Relaxed);
        s.played_frames.store(0, Relaxed);
        s.position_frames.store(m.offset_frames, Relaxed);
        s.token.store(m.token, Relaxed);
        s.switches.fetch_add(1, Release);
        self.current = Some(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(n: usize, v: u8) -> Vec<u8> {
        vec![v; n]
    }

    #[test]
    fn plays_tracks_back_to_back_and_switches_at_the_boundary() {
        let (mut w, mut r, s) = transport(4096, 4);
        w.mark(1, 0);
        w.write(&bytes(400, 1), || false);
        w.mark(2, 0);
        w.write(&bytes(400, 2), || false);
        w.end();
        let mut out = vec![9u8; 600];
        assert_eq!(r.fill(&mut out), 600);
        assert!(out[..400].iter().all(|b| *b == 1) && out[400..].iter().all(|b| *b == 2));
        assert_eq!(s.token.load(SeqCst), 2);
        assert_eq!(s.prev_token.load(SeqCst), 1);
        assert_eq!(s.prev_played_frames.load(SeqCst), 100);
        assert_eq!(s.position_frames.load(SeqCst), 50);
        let mut out = vec![9u8; 400];
        assert_eq!(r.fill(&mut out), 200);
        assert!(out[200..].iter().all(|b| *b == 0));
        assert!(s.drained.load(SeqCst));
        assert_eq!(s.underruns.load(SeqCst), 0);
    }

    #[test]
    fn seek_discards_buffered_audio() {
        let (mut w, mut r, s) = transport(4096, 4);
        w.mark(1, 0);
        w.write(&bytes(800, 1), || false);
        let mut out = vec![0u8; 100];
        r.fill(&mut out);
        // Seek: drop the rest, continue from frame 1000 of the same track.
        w.discard_all();
        w.mark(1, 1000);
        w.write(&bytes(200, 7), || false);
        let mut out = vec![0u8; 200];
        assert_eq!(r.fill(&mut out), 200);
        assert!(out.iter().all(|b| *b == 7), "{:?}", &out[..8]);
        assert_eq!(s.position_frames.load(SeqCst), 1050);
        // 25 frames before the seek + 50 after: seeking does not reset the played time.
        assert_eq!(s.played_frames.load(SeqCst), 75);
        assert_eq!(s.switches.load(SeqCst), 1);
    }

    #[test]
    fn replacing_a_prefetched_track_keeps_the_current_one() {
        let (mut w, mut r, s) = transport(4096, 4);
        w.mark(1, 0);
        w.write(&bytes(400, 1), || false);
        w.mark(2, 0); // prefetched next
        w.write(&bytes(400, 2), || false);
        let start = w.mark_start(2).unwrap();
        w.discard_from(start); // queue changed: next is now track 3
        w.mark(3, 0);
        w.write(&bytes(400, 3), || false);
        let mut out = vec![0u8; 800];
        assert_eq!(r.fill(&mut out), 800);
        assert!(out[..400].iter().all(|b| *b == 1));
        assert!(out[400..].iter().all(|b| *b == 3));
        assert_eq!(s.token.load(SeqCst), 3);
    }

    #[test]
    fn underrun_is_counted_only_while_playing() {
        let (mut w, mut r, s) = transport(4096, 4);
        let mut out = vec![0u8; 64];
        r.fill(&mut out); // nothing yet: not an underrun
        assert_eq!(s.underruns.load(SeqCst), 0);
        w.mark(1, 0);
        w.write(&bytes(16, 1), || false);
        r.fill(&mut out);
        assert_eq!(s.underruns.load(SeqCst), 1);
    }
}
