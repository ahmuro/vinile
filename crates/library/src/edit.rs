//! Editing playlists from the app.
//!
//! Every edit re-reads the `.m3u8`, applies the change to that fresh copy and writes it back
//! atomically, so changes made by other programs in the meantime are kept. Entries the UI
//! refers to are found again by position and location line. The database mirror is updated
//! right away; the watcher then sees an unchanged file and does nothing.

use std::collections::HashSet;
use std::path::PathBuf;

use rusqlite::params;
use vinile_playlists::{Entry, EntryInfo, Playlist, location_for, write_atomic};
use xxhash_rust::xxh3::xxh3_64;

use crate::Library;

/// An entry as the UI saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRef {
    pub position: usize,
    pub location: String,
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
fn locate(pl: &Playlist, r: &EntryRef, taken: &HashSet<usize>) -> Option<usize> {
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

impl Library {
    fn playlist_file(&self, id: i64) -> anyhow::Result<(String, PathBuf)> {
        let conn = self.writer();
        let rel: String = conn
            .query_row("SELECT path FROM playlists WHERE id = ?1", [id], |r| r.get(0))
            .map_err(|_| EditError::Gone)?;
        let abs = self.root.join(&rel);
        Ok((rel, abs))
    }

    /// New entries (in the playlist's own style) for these tracks.
    fn entries_for(&self, pl: &Playlist, tracks: &[i64], dir: &std::path::Path) -> anyhow::Result<Vec<Entry>> {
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
    fn edit_file(&self, id: i64, f: impl FnOnce(&mut Playlist, &std::path::Path) -> anyhow::Result<()>) -> anyhow::Result<()> {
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

    /// Add tracks at `at` (entry index) or at the end.
    pub fn add_to_playlist(&self, id: i64, tracks: &[i64], at: Option<usize>) -> anyhow::Result<()> {
        self.edit_file(id, |pl, dir| {
            let new = self.entries_for(pl, tracks, dir)?;
            let at = at.unwrap_or(pl.entries.len()).min(pl.entries.len());
            pl.entries.splice(at..at, new);
            Ok(())
        })
    }

    /// Remove entries; returns them as they were (position and every line), for Undo.
    pub fn remove_from_playlist(&self, id: i64, entries: &[EntryRef]) -> anyhow::Result<Vec<(usize, Entry)>> {
        let mut removed = Vec::new();
        self.edit_file(id, |pl, _| {
            let mut taken = HashSet::new();
            for r in entries {
                if let Some(i) = locate(pl, r, &taken) {
                    taken.insert(i);
                }
            }
            let mut idx: Vec<usize> = taken.into_iter().collect();
            idx.sort_unstable_by(|a, b| b.cmp(a));
            for i in idx {
                removed.push((i, pl.entries.remove(i)));
            }
            removed.reverse();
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
            let mut taken = HashSet::new();
            for r in entries {
                if let Some(i) = locate(pl, r, &taken) {
                    taken.insert(i);
                }
            }
            let mut idx: Vec<usize> = taken.into_iter().collect();
            idx.sort_unstable();
            let before = idx.iter().filter(|&&i| i < to).count();
            let mut moved = Vec::new();
            for &i in idx.iter().rev() {
                moved.push(pl.entries.remove(i));
            }
            moved.reverse();
            let at = to.saturating_sub(before).min(pl.entries.len());
            pl.entries.splice(at..at, moved);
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
        let _files = self.playlist_files();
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
        let mtime = crate::sync::stat(&new_abs).map(|s| s.mtime_ns).unwrap_or(0);
        conn.execute(
            "UPDATE playlists SET path = ?1, title = ?2, content_hash = ?3, mtime_ns = ?4 WHERE id = ?5",
            params![new_rel, title, format!("{:016x}", xxh3_64(&out)), mtime, id],
        )?;
        conn.execute("UPDATE playlist_covers SET path = ?1 WHERE path = ?2", params![new_rel, old_rel])?;
        Ok(())
    }

    /// Absolute path of a playlist file (for trashing or "open folder").
    pub fn playlist_path(&self, id: i64) -> anyhow::Result<PathBuf> {
        Ok(self.playlist_file(id)?.1)
    }
}
