//! Live library: inotify via `notify`, debounced, applied in small batches.
//!
//! Changes made by taggers, file managers or sync tools (in-place writes, temp-file + rename,
//! deletes, moves) show up in the database within ~1–2 s. Files that cannot be read yet (still
//! being copied), and changes that could not be saved, are retried with backoff.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{select, unbounded, Receiver, Sender};
use notify::event::ModifyKind;
use notify::{EventKind, RecursiveMode};
use notify_debouncer_full::{new_debouncer, DebounceEventResult};

use crate::sync::kind_of;
use crate::{Library, LibraryEvent, contained};

const DEBOUNCE: Duration = Duration::from_millis(600);
const RETRY_DELAYS: [u64; 5] = [1, 2, 4, 8, 16];

pub struct Watcher {
    _debouncer: notify_debouncer_full::Debouncer<notify::RecommendedWatcher, notify_debouncer_full::RecommendedCache>,
    stop: Sender<()>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

pub fn start(lib: Arc<Library>) -> anyhow::Result<Watcher> {
    let (tx, rx) = unbounded::<Vec<PathBuf>>();
    let mut debouncer = new_debouncer(DEBOUNCE, None, move |res: DebounceEventResult| match res {
        Ok(events) => {
            let paths: Vec<PathBuf> = events
                .into_iter()
                .flat_map(|e| {
                    // A folder moved or deleted whole is one event, with none for what is in it.
                    // (Its other events only say that something in it changed.)
                    let whole = matches!(e.kind, EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_)));
                    e.event.paths.into_iter().filter(move |p| whole || kind_of(p).is_some())
                })
                .collect();
            if !paths.is_empty() {
                let _ = tx.send(paths);
            }
        }
        Err(errs) => {
            for e in errs {
                tracing::warn!("watch error: {e}");
            }
        }
    })?;
    debouncer.watch(&lib.root, RecursiveMode::Recursive)?;
    let (stop_tx, stop_rx) = unbounded();
    std::thread::Builder::new().name("vinile-watch".into()).spawn(move || worker(lib, rx, stop_rx))?;
    Ok(Watcher { _debouncer: debouncer, stop: stop_tx })
}

/// Paths to try again: path → (attempt, due).
type Retries = HashMap<PathBuf, (usize, Instant)>;

/// Note how a batch went. `again`: the paths of it to try again, each a little later than the
/// last time, and given up after [`RETRY_DELAYS`]. The rest are done with.
fn settle(retries: &mut Retries, batch: &[PathBuf], again: &[PathBuf], now: Instant) {
    let again: HashSet<&PathBuf> = again.iter().collect();
    for p in batch.iter().filter(|p| !again.contains(p)) {
        retries.remove(p);
    }
    for p in again {
        let attempt = retries.get(p).map_or(0, |(a, _)| a + 1);
        match RETRY_DELAYS.get(attempt) {
            Some(secs) => {
                retries.insert(p.clone(), (attempt, now + Duration::from_secs(*secs)));
            }
            None => {
                retries.remove(p);
                tracing::warn!("giving up on {}, after several tries", p.display());
            }
        }
    }
}

fn worker(lib: Arc<Library>, rx: Receiver<Vec<PathBuf>>, stop: Receiver<()>) {
    let mut retries = Retries::new();
    loop {
        let timeout = retries.values().map(|(_, due)| due.saturating_duration_since(Instant::now())).min();
        let mut batch: Vec<PathBuf> = select! {
            recv(rx) -> msg => match msg { Ok(p) => p, Err(_) => return },
            recv(stop) -> _ => return,
            default(timeout.unwrap_or(Duration::from_secs(3600))) => Vec::new(),
        };
        // Coalesce anything else already queued.
        while let Ok(more) = rx.try_recv() {
            batch.extend(more);
        }
        let now = Instant::now();
        let due: Vec<PathBuf> = retries.iter().filter(|(_, (_, d))| *d <= now).map(|(p, _)| p.clone()).collect();
        for p in &due {
            batch.push(p.clone());
        }
        let (files, others): (Vec<PathBuf>, Vec<PathBuf>) = batch.into_iter().partition(|p| kind_of(p).is_some());
        batch = files;
        for p in others {
            match lib.in_folder(&p) {
                Ok(files) => batch.extend(files),
                Err(e) => tracing::error!("{} could not be looked at: {e:#}", p.display()),
            }
        }
        if batch.is_empty() {
            continue;
        }
        match contained(|| lib.apply(&batch, false)) {
            Ok(report) => {
                settle(&mut retries, &batch, &report.retry, Instant::now());
                if !report.is_empty() || !report.playlists_repaired.is_empty() {
                    lib.emit(LibraryEvent::Changed(Box::new(report)));
                }
            }
            // Nothing of it was saved (a full disk, say): all of it again, later.
            Err(e) => {
                tracing::error!("applying file changes failed: {e:#}");
                settle(&mut retries, &batch, &batch, Instant::now());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_that_fails_waits_longer_each_time_then_stops() {
        let (a, b) = (PathBuf::from("a.mp3"), PathBuf::from("b.mp3"));
        // The same path twice (it had a new event while a retry was due) counts once.
        let batch = [a.clone(), b.clone(), a.clone()];
        let mut r = Retries::new();
        let now = Instant::now();
        for (n, secs) in RETRY_DELAYS.iter().enumerate() {
            settle(&mut r, &batch, &batch, now);
            assert_eq!(r[&a], (n, now + Duration::from_secs(*secs)), "never due at once");
        }
        // One of them works: only the other is given up.
        settle(&mut r, &batch, std::slice::from_ref(&b), now);
        assert!(r.is_empty());
        settle(&mut r, &batch, std::slice::from_ref(&b), now);
        assert_eq!(r.keys().collect::<Vec<_>>(), [&b]);
    }
}
