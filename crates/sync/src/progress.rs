//! What a sync is doing, for whoever watches it, and a way to stop it.

use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::change::{Change, What};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    #[default]
    Connecting,
    /// What was done on the phone comes in.
    Changes,
    /// The library goes there.
    Library,
    Copying,
}

/// What came back from the phone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Came {
    pub plays: usize,
    pub likes: usize,
    pub playlists: usize,
    /// Continue playing, "not this mood", lyrics timing.
    pub others: usize,
}

impl Came {
    pub fn any(&self) -> bool {
        *self != Came::default()
    }

    fn count(&mut self, c: &Change) {
        *match c.what {
            What::Play { .. } => &mut self.plays,
            What::Like { .. } => &mut self.likes,
            What::Playlist { .. } => &mut self.playlists,
            What::Mood { .. } | What::LyricsOffset { .. } | What::Resume { .. } | What::Forget { .. } => &mut self.others,
        } += 1;
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Now {
    pub stage: Stage,
    pub came: Came,
    /// Songs copied, and how many there are to copy.
    pub songs: usize,
    pub of_songs: usize,
    pub bytes: u64,
    pub of_bytes: u64,
}

/// It was stopped here.
#[derive(Debug, thiserror::Error)]
#[error("the sync was stopped on the computer")]
pub struct Stopped;

/// Of one sync.
#[derive(Default)]
pub struct Progress {
    now: Mutex<Now>,
    stopped: AtomicBool,
    connections: Mutex<Vec<TcpStream>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Progress {
    pub fn now(&self) -> Now {
        *lock(&self.now)
    }

    /// Stop soon, wherever it is. What was copied stays, and the next sync goes on from there.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Who waits for the phone's next word hears the end. The phone can still be told why.
        for c in lock(&self.connections).iter() {
            let _ = c.shutdown(Shutdown::Read);
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    pub(crate) fn go_on(&self) -> Result<(), Stopped> {
        if self.is_stopped() { Err(Stopped) } else { Ok(()) }
    }

    /// A connection that stopping has to end.
    pub(crate) fn uses(&self, c: &TcpStream) {
        let mut all = lock(&self.connections);
        if self.is_stopped() {
            let _ = c.shutdown(Shutdown::Read);
        }
        all.extend(c.try_clone());
    }

    pub(crate) fn ended(&self) {
        lock(&self.connections).clear();
    }

    pub(crate) fn stage(&self, s: Stage) {
        lock(&self.now).stage = s;
    }

    pub(crate) fn came<'a>(&self, changes: impl Iterator<Item = &'a Change>) {
        let mut now = lock(&self.now);
        changes.for_each(|c| now.came.count(c));
    }

    pub(crate) fn to_copy(&self, songs: usize, bytes: u64) {
        let mut now = lock(&self.now);
        (now.of_songs, now.of_bytes) = (songs, bytes);
    }

    pub(crate) fn song(&self, size: u64) -> Song<'_> {
        Song { of: self, size, sent: 0, done: false }
    }
}

/// A song on its way.
pub(crate) struct Song<'a> {
    of: &'a Progress,
    size: u64,
    sent: u64,
    done: bool,
}

impl Song<'_> {
    pub fn sent(&mut self, n: usize) {
        self.sent += n as u64;
        lock(&self.of.now).bytes += n as u64;
    }

    pub fn done(mut self) {
        self.done = true;
        let mut now = lock(&self.of.now);
        now.songs += 1;
        now.bytes += self.size - self.sent.min(self.size);
    }
}

impl Drop for Song<'_> {
    /// One that was cut off is sent again from its start.
    fn drop(&mut self) {
        if !self.done {
            lock(&self.of.now).bytes -= self.sent;
        }
    }
}
