//! Home → Continue playing: albums, playlists, artists, genres and mixes left part-way, and
//! resuming them where they stopped.
//!
//! Each track that ends in one of those contexts updates the context's resume point (app
//! data): the track, where in it playback stopped, whether it was played in shuffle, and what
//! has been heard since the context was started. Starting a context from the top drops its
//! point; playing it to the end does too.

use std::time::{SystemTime, UNIX_EPOCH};

use vinile_library::Library;
use vinile_library::mixes::ResumePoint;
use vinile_playback::engine::Command;

use crate::app::App;
use crate::cards::CardKind;

#[derive(Clone)]
pub struct ContinueItem {
    pub context: String,
    /// The card it shows as (the album, playlist, mix…).
    pub card: (CardKind, usize),
    /// How far through, 0 to 1.
    pub progress: f64,
    /// "Track 5 of 12", "34 of 609 played", "2:10 left".
    pub note: String,
    pub point: ResumePoint,
}

thread_local! {
    /// When each context was last started from the top (unix ms): a track that began before
    /// that belongs to the run that start replaced, even if its end is reported after it.
    static STARTED: std::cell::RefCell<std::collections::HashMap<String, i64>> = Default::default();
}

/// Points older than this aren't offered.
const KEEP_DAYS: i64 = 30;
const SHOWN: usize = 8;

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Contexts that can be continued (not radio, search results, history imports…).
pub fn resumable(context: &str) -> bool {
    ["album:", "playlist:", "artist:", "genre:", "mix:"].iter().any(|p| context.starts_with(p))
}

/// The card and the tracks (in play order) of a context.
pub fn context_tracks(app: &App, context: &str) -> Option<((CardKind, usize), Vec<usize>)> {
    let (kind, arg) = context.split_once(':')?;
    if kind == "mix" {
        let set = app.current_mixes();
        let i = set.get(arg)?;
        return Some(((CardKind::Mix, i), set.mixes[i].tracks.clone()));
    }
    let id: i64 = arg.parse().ok()?;
    let s = app.store();
    let card = match kind {
        "album" => (CardKind::Album, *s.album_ix.get(&id)?),
        "playlist" => (CardKind::Playlist, *s.playlist_ix.get(&id)?),
        "artist" => (CardKind::Artist, *s.artist_ix.get(&id)?),
        "genre" => (CardKind::Genre, *s.genre_ix.get(&id)?),
        _ => return None,
    };
    drop(s);
    let (_, tracks) = card.0.tracks(app, card.1);
    Some((card, tracks))
}

fn mmss(secs: f64) -> String {
    let s = secs.max(0.0).round() as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

impl App {
    /// A track of `context` (begun at `started_at_ms`) ended: move its resume point on.
    pub fn note_played(&self, context: &str, track_id: i64, started_at_ms: i64, position_secs: f64, duration: Option<f64>, moved_on: bool) {
        if !resumable(context) || STARTED.with(|s| s.borrow().get(context).is_some_and(|&t| started_at_ms < t)) {
            return;
        }
        let Some((_, tracks)) = context_tracks(self, context) else { return };
        let ids: Vec<i64> = {
            let s = self.store();
            tracks.iter().map(|&t| s.tracks[t].id).collect()
        };
        if !ids.contains(&track_id) {
            return;
        }
        // Moving on, or stopped in its last seconds: carry on with the next track.
        let finished = moved_on || duration.is_some_and(|d| position_secs >= d - 5.0);
        let shuffled = self.player.get().is_some_and(|p| p.player.queue().shuffle());
        let old = self.lib.reader().ok().and_then(|c| Library::resume_point(&c, context).ok().flatten());
        let mut heard = old.map(|o| o.heard).unwrap_or_default();
        if !heard.contains(&track_id) {
            heard.push(track_id);
        }
        let done = if shuffled { ids.iter().all(|i| heard.contains(i)) } else { finished && ids.last() == Some(&track_id) };
        let r = if done {
            self.lib.forget_resume_point(context)
        } else {
            self.lib.save_resume_point(&ResumePoint {
                context: context.to_string(),
                track_id,
                position_ms: if finished { 0 } else { (position_secs * 1000.0) as i64 },
                finished,
                shuffled,
                heard,
                updated_at_ms: now_ms(),
            })
        };
        if let Err(e) = r {
            tracing::warn!("could not keep where {context} stopped: {e:#}");
        }
    }

    /// A context was started from the top: it no longer continues from where it was.
    pub fn context_started(&self, context: &str) {
        if resumable(context) {
            STARTED.with(|s| s.borrow_mut().insert(context.to_string(), now_ms()));
            let _ = self.lib.forget_resume_point(context);
        }
    }

    /// What Home offers to continue, most recent first (and keeps it for the cards).
    pub fn refresh_continue(&self) -> usize {
        let points = self.lib.reader().ok().and_then(|c| Library::resume_points(&c, 40).ok()).unwrap_or_default();
        let current = self.playing_context();
        let cutoff = now_ms() - KEEP_DAYS * 86_400_000;
        let mut items = Vec::new();
        for p in points {
            if items.len() >= SHOWN {
                break;
            }
            if current.as_deref() == Some(p.context.as_str()) || p.updated_at_ms < cutoff {
                continue;
            }
            let Some((card, tracks)) = context_tracks(self, &p.context) else { continue };
            let s = self.store();
            let ids: Vec<i64> = tracks.iter().map(|&t| s.tracks[t].id).collect();
            let n = ids.len();
            if n == 0 {
                continue;
            }
            let (progress, note) = if p.shuffled {
                let heard = ids.iter().filter(|i| p.heard.contains(i)).count();
                if heard >= n {
                    continue;
                }
                (heard as f64 / n as f64, format!("{heard} of {n} played · shuffle"))
            } else {
                let Some(at) = ids.iter().position(|&i| i == p.track_id) else { continue };
                let dur = s.tracks[tracks[at]].duration.max(1.0);
                let into = if p.finished { 1.0 } else { (p.position_ms as f64 / 1000.0 / dur).clamp(0.0, 1.0) };
                let next = if p.finished { at + 1 } else { at };
                if next >= n {
                    continue;
                }
                let note = if n == 1 { format!("{} left", mmss(dur - p.position_ms as f64 / 1000.0)) } else { format!("Track {} of {n}", next + 1) };
                ((at as f64 + into) / n as f64, note)
            };
            items.push(ContinueItem { context: p.context.clone(), card, progress, note, point: p });
        }
        let n = items.len();
        *self.continue_items.borrow_mut() = items;
        n
    }

    /// Carry on with Continue playing item `i` where it stopped.
    pub fn resume(&self, i: usize) {
        let Some(item) = self.continue_items.borrow().get(i).cloned() else { return };
        let Some((_, tracks)) = context_tracks(self, &item.context) else { return };
        let s = self.store();
        let ids: Vec<i64> = tracks.iter().map(|&t| s.tracks[t].id).collect();
        drop(s);
        let p = &item.point;
        let at_secs = if p.finished { 0.0 } else { p.position_ms as f64 / 1000.0 };
        let (items, start, shuffle) = if p.shuffled {
            // What is left of the shuffled pass, the interrupted track first.
            let left: Vec<(usize, i64)> =
                tracks.iter().copied().zip(ids.iter().copied()).filter(|(_, id)| !p.heard.contains(id) || (!p.finished && *id == p.track_id)).collect();
            let start = if p.finished { 0 } else { left.iter().position(|x| x.1 == p.track_id).unwrap_or(0) };
            (left.into_iter().map(|x| x.0).collect(), start, true)
        } else {
            let at = ids.iter().position(|&i| i == p.track_id).unwrap_or(0);
            (tracks.clone(), if p.finished { at + 1 } else { at }, false)
        };
        if items.is_empty() || start >= items.len() {
            return;
        }
        let start = if shuffle && p.finished { (gtk::glib::random_int() as usize) % items.len() } else { start };
        self.player().send(Command::PlayContext { context_id: Some(item.context.clone()), items: self.items(&items), start, shuffle });
        if at_secs > 1.0 {
            self.player().send(Command::Seek(at_secs));
        }
    }
}
