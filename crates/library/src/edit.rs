//! Editing playlists from the app.
//!
//! Every edit re-reads the `.m3u8`, applies the change to that fresh copy and writes it back
//! atomically, so changes made by other programs in the meantime are kept. Entries the UI
//! refers to are found again by position and location line. The database mirror is updated
//! right away; the watcher then sees an unchanged file and does nothing.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rusqlite::params;
use vinile_playlists::{Entry, EntryInfo, Playlist, location_for, write_atomic};

use crate::Library;
use crate::insights::COPY_MS;
use crate::model::norm;

/// An entry as the UI saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRef {
    pub position: usize,
    pub location: String,
}

/// A track that a playlist has already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlreadyIn {
    pub track: i64,
    /// The one in the playlist: the same track, or another copy of the song.
    pub present: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("a playlist called “{0}” already exists")]
    Exists(String),
    #[error("the name is empty")]
    EmptyName,
    #[error("the playlist no longer exists")]
    Gone,
}

/// A file name for a playlist title (no path separators, no leading dot).
pub fn file_name_for(title: &str) -> Option<String> {
    let mut name: String = title
        .trim()
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | '\0') || c.is_control() { '-' } else { c })
        .collect();
    while name.starts_with('.') {
        name.remove(0);
    }
    let name: String = name.trim().chars().take(120).collect();
    (!name.is_empty()).then(|| format!("{name}.m3u8"))
}

/// Find the entry `r` refers to in a freshly read playlist.
pub fn locate(pl: &Playlist, r: &EntryRef, taken: &HashSet<usize>) -> Option<usize> {
    if pl.entries.get(r.position).is_some_and(|e| e.location == r.location) && !taken.contains(&r.position) {
        return Some(r.position);
    }
    pl.entries
        .iter()
        .enumerate()
        .filter(|(i, e)| e.location == r.location && !taken.contains(i))
        .min_by_key(|(i, _)| (*i as i64 - r.position as i64).abs())
        .map(|(i, _)| i)
}

/// Take entries out; returns them as they were (position and every line).
pub fn take_out(pl: &mut Playlist, entries: &[EntryRef]) -> Vec<(usize, Entry)> {
    let mut idx = find_all(pl, entries);
    idx.reverse();
    let mut removed: Vec<(usize, Entry)> = idx.into_iter().map(|i| (i, pl.entries.remove(i))).collect();
    removed.reverse();
    removed
}

/// Move entries (keeping their order) so they sit before the entry that was at `to`.
pub fn move_to(pl: &mut Playlist, entries: &[EntryRef], to: usize) {
    let idx = find_all(pl, entries);
    let before = idx.iter().filter(|&&i| i < to).count();
    let mut moved: Vec<Entry> = idx.iter().rev().map(|&i| pl.entries.remove(i)).collect();
    moved.reverse();
    let at = to.saturating_sub(before).min(pl.entries.len());
    pl.entries.splice(at..at, moved);
}

/// Where these entries are, in playlist order.
fn find_all(pl: &Playlist, entries: &[EntryRef]) -> Vec<usize> {
    let mut taken = HashSet::new();
    for r in entries {
        if let Some(i) = locate(pl, r, &taken) {
            taken.insert(i);
        }
    }
    let mut idx: Vec<usize> = taken.into_iter().collect();
    idx.sort_unstable();
    idx
}

impl Library {
    /// The track an entry's location means, for a playlist in `dir`.
    pub fn track_at(&self, c: &rusqlite::Connection, location: &str, dir: &std::path::Path) -> Option<i64> {
        let rel = vinile_playlists::resolve_location(location, dir).and_then(|p| self.rel(&p))?;
        c.prepare_cached("SELECT id FROM tracks WHERE path = ?1 OR path_nfc = ?2 ORDER BY path = ?1 DESC LIMIT 1")
            .and_then(|mut q| q.query_row(params![rel, crate::sync::nfc(&rel)], |r| r.get(0)))
            .ok()
    }

    fn playlist_file(&self, id: i64) -> anyhow::Result<(String, PathBuf)> {
        let conn = self.writer();
        let rel: String = conn
            .query_row("SELECT path FROM playlists WHERE id = ?1", [id], |r| r.get(0))
            .map_err(|_| EditError::Gone)?;
        let abs = self.root.join(&rel);
        Ok((rel, abs))
    }

    /// New entries (in the playlist's own style) for these tracks.
    pub fn entries_for(&self, pl: &Playlist, tracks: &[i64], dir: &std::path::Path) -> anyhow::Result<Vec<Entry>> {
        let style = pl.style();
        let conn = self.writer();
        let mut q = conn.prepare(
            "SELECT t.path, t.title, t.artist_display, COALESCE(a.title, ''), t.duration_ms
             FROM tracks t LEFT JOIN albums a ON a.id = t.album_id WHERE t.id = ?1",
        )?;
        let mut out = Vec::new();
        for id in tracks {
            let row: Option<(String, String, String, String, i64)> = q
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
                .ok();
            let Some((rel, title, artist, album, ms)) = row else { continue };
            let info = EntryInfo {
                location: location_for(&self.root.join(&rel), dir),
                artist: &artist,
                album: &album,
                title: &title,
                duration_secs: ms as f64 / 1000.0,
            };
            out.push(Playlist::make_entry(style, &info));
        }
        Ok(out)
    }

    /// Re-read, change, write back, refresh the mirror.
    pub fn edit_file(&self, id: i64, f: impl FnOnce(&mut Playlist, &std::path::Path) -> anyhow::Result<()>) -> anyhow::Result<()> {
        let (_, abs) = self.playlist_file(id)?;
        let files = self.playlist_files();
        let bytes = std::fs::read(&abs).map_err(|_| EditError::Gone)?;
        let mut pl = Playlist::parse(&bytes);
        let dir = abs.parent().unwrap_or(&self.root).to_path_buf();
        f(&mut pl, &dir)?;
        let out = pl.to_bytes();
        if out != bytes {
            write_atomic(&abs, &out)?;
            drop(files);
            self.apply(std::slice::from_ref(&abs), false)?;
        }
        Ok(())
    }

    /// Create `<title>.m3u8` in the music folder; returns the new playlist's id.
    pub fn create_playlist(&self, title: &str, tracks: &[i64]) -> anyhow::Result<i64> {
        let title = title.trim();
        let name = file_name_for(title).ok_or(EditError::EmptyName)?;
        let abs = self.root.join(&name);
        if abs.exists() {
            return Err(EditError::Exists(title.to_string()).into());
        }
        let mut pl = Playlist::new(Some(title));
        let entries = self.entries_for(&pl, tracks, &self.root.clone())?;
        pl.entries.extend(entries);
        write_atomic(&abs, &pl.to_bytes())?;
        self.apply(std::slice::from_ref(&abs), false)?;
        let conn = self.writer();
        Ok(conn.query_row("SELECT id FROM playlists WHERE path = ?1", [&name], |r| r.get(0))?)
    }

    /// Add tracks at `at` (entry index) or at the end. Returns the new entries, for Undo.
    pub fn add_to_playlist(&self, id: i64, tracks: &[i64], at: Option<usize>) -> anyhow::Result<Vec<EntryRef>> {
        let mut added = Vec::new();
        self.edit_file(id, |pl, dir| {
            let new = self.entries_for(pl, tracks, dir)?;
            let at = at.unwrap_or(pl.entries.len()).min(pl.entries.len());
            added = new.iter().enumerate().map(|(i, e)| EntryRef { position: at + i, location: e.location.clone() }).collect();
            pl.entries.splice(at..at, new);
            Ok(())
        })?;
        Ok(added)
    }

    /// Which of `tracks` the playlist has already, each once and in the order given: the same
    /// track, or another copy of the song, by the rule of Insights' "Probable duplicates" (the
    /// same audio, or the same artist and title and about the same length). Copies that were
    /// checked there and dismissed don't count.
    pub fn already_in(&self, playlist: i64, tracks: &[i64]) -> anyhow::Result<Vec<AlreadyIn>> {
        struct Song {
            id: i64,
            audio: Option<String>,
            name: (String, String),
            ms: i64,
        }
        let song = |r: &rusqlite::Row| {
            Ok(Song { id: r.get(0)?, audio: r.get(1)?, name: (norm(&r.get::<_, String>(2)?), norm(&r.get::<_, String>(3)?)), ms: r.get(4)? })
        };
        const COLUMNS: &str = "t.id, t.audio_id, t.artist_display, t.title, t.duration_ms";
        let c = self.reader()?;
        let mut q = c.prepare(&format!(
            "SELECT {COLUMNS} FROM playlist_entries e JOIN tracks t ON t.id = e.track_id
             WHERE e.playlist_id = ?1 AND t.missing_since IS NULL ORDER BY e.position"
        ))?;
        let present: Vec<Song> = q.query_map([playlist], song)?.collect::<Result<_, _>>()?;
        let ids: HashSet<i64> = present.iter().map(|s| s.id).collect();
        let mut by_audio: HashMap<&str, Vec<&Song>> = HashMap::new();
        let mut by_name: HashMap<&(String, String), Vec<&Song>> = HashMap::new();
        for s in &present {
            if let Some(a) = s.audio.as_deref() {
                by_audio.entry(a).or_default().push(s);
            }
            if !s.name.1.is_empty() {
                by_name.entry(&s.name).or_default().push(s);
            }
        }
        let mut track = c.prepare(&format!("SELECT {COLUMNS} FROM tracks t WHERE t.id = ?1"))?;
        let mut dismissed = c.prepare("SELECT EXISTS (SELECT 1 FROM duplicate_dismissals WHERE a = min(?1, ?2) AND b = max(?1, ?2))")?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &id in tracks.iter().filter(|t| seen.insert(**t)) {
            if ids.contains(&id) {
                out.push(AlreadyIn { track: id, present: id });
                continue;
            }
            let Ok(t) = track.query_row([id], song) else { continue };
            let same_audio = t.audio.as_deref().and_then(|a| by_audio.get(a)).into_iter().flatten();
            let same_name = by_name.get(&t.name).into_iter().flatten().filter(|s| (s.ms - t.ms).abs() <= COPY_MS);
            for s in same_audio.chain(same_name) {
                if !dismissed.query_row([id, s.id], |r| r.get::<_, bool>(0))? {
                    out.push(AlreadyIn { track: id, present: s.id });
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Remove entries; returns them as they were (position and every line), for Undo.
    pub fn remove_from_playlist(&self, id: i64, entries: &[EntryRef]) -> anyhow::Result<Vec<(usize, Entry)>> {
        let mut removed = Vec::new();
        self.edit_file(id, |pl, _| {
            removed = take_out(pl, entries);
            Ok(())
        })?;
        Ok(removed)
    }

    /// Undo a removal: the entries go back where they were (each line as it was).
    pub fn restore_to_playlist(&self, id: i64, removed: &[(usize, Entry)]) -> anyhow::Result<()> {
        self.edit_file(id, |pl, _| {
            let mut back = removed.to_vec();
            back.sort_by_key(|(i, _)| *i);
            for (i, e) in back {
                let at = i.min(pl.entries.len());
                pl.entries.insert(at, e);
            }
            Ok(())
        })
    }

    /// Move entries (keeping their order) so they sit before the entry that was at `to`
    /// (`to` = number of entries → the end).
    pub fn move_in_playlist(&self, id: i64, entries: &[EntryRef], to: usize) -> anyhow::Result<()> {
        self.edit_file(id, |pl, _| {
            move_to(pl, entries, to);
            Ok(())
        })
    }

    /// Rename: the file becomes `<title>.m3u8` and `#PLAYLIST` is updated. The playlist keeps its
    /// id and custom cover.
    pub fn rename_playlist(&self, id: i64, title: &str) -> anyhow::Result<()> {
        let title = title.trim();
        let name = file_name_for(title).ok_or(EditError::EmptyName)?;
        let (old_rel, old_abs) = self.playlist_file(id)?;
        let dir = old_abs.parent().unwrap_or(&self.root).to_path_buf();
        let new_abs = dir.join(&name);
        let new_rel = self.rel(&new_abs).ok_or(EditError::Gone)?;
        let files = self.playlist_files();
        let bytes = std::fs::read(&old_abs).map_err(|_| EditError::Gone)?;
        let mut pl = Playlist::parse(&bytes);
        pl.set_title(title);
        let out = pl.to_bytes();
        // Hold the DB while the files change, so the watcher cannot see a half-done rename.
        let conn = self.writer();
        if new_abs != old_abs {
            if new_abs.exists() {
                return Err(EditError::Exists(title.to_string()).into());
            }
            write_atomic(&new_abs, &out)?;
            std::fs::remove_file(&old_abs)?;
        } else {
            write_atomic(&new_abs, &out)?;
        }
        conn.execute("UPDATE playlists SET path = ?1, title = ?2, content_hash = '' WHERE id = ?3", params![new_rel, title, id])?;
        conn.execute("UPDATE playlist_covers SET path = ?1 WHERE path = ?2", params![new_rel, old_rel])?;
        drop(conn);
        drop(files);
        // Read like any other: another program may have put something in it that nobody saw yet.
        self.apply(std::slice::from_ref(&new_abs), false)?;
        Ok(())
    }

    /// Absolute path of a playlist file (for trashing or "open folder").
    pub fn playlist_path(&self, id: i64) -> anyhow::Result<PathBuf> {
        Ok(self.playlist_file(id)?.1)
    }
}
