//! Live library: inotify via `notify`, debounced, applied in small batches.
//!
//! Changes made by taggers, file managers or sync tools (in-place writes, temp-file + rename,
//! deletes, moves) show up in the database within ~1–2 s. Files that cannot be read yet (still
//! being copied) are retried with backoff.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{select, unbounded, Receiver, Sender};
use notify::RecursiveMode;
use notify_debouncer_full::{new_debouncer, DebounceEventResult};

use crate::sync::kind_of;
use crate::{Library, LibraryEvent};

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
                .flat_map(|e| e.event.paths)
                .filter(|p| kind_of(p).is_some())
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

fn worker(lib: Arc<Library>, rx: Receiver<Vec<PathBuf>>, stop: Receiver<()>) {
    // path → (attempt, due)
    let mut retries: HashMap<PathBuf, (usize, Instant)> = HashMap::new();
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
        if batch.is_empty() {
            continue;
        }
        match lib.apply(&batch, false) {
            Ok(report) => {
                for p in &batch {
                    if !report.retry.contains(p) {
                        retries.remove(p);
                    }
                }
                for p in &report.retry {
                    let attempt = retries.get(p).map(|(a, _)| a + 1).unwrap_or(0);
                    if attempt < RETRY_DELAYS.len() {
                        retries.insert(p.clone(), (attempt, Instant::now() + Duration::from_secs(RETRY_DELAYS[attempt])));
                    } else {
                        retries.remove(p);
                        tracing::warn!("giving up on unreadable file {}", p.display());
                    }
                }
                if !report.is_empty() || !report.playlists_repaired.is_empty() {
                    lib.emit(LibraryEvent::Changed(Box::new(report)));
                }
            }
            Err(e) => tracing::error!("applying file changes failed: {e:#}"),
        }
    }
}
