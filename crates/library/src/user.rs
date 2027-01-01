//! User state other than play events: likes, playlist covers, and history queries the UI uses.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};

use crate::Library;
use crate::changes::{self, What};

/// Per-track listening numbers for table columns and sorting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayStats {
    pub plays: i64,
    pub last_played_ms: Option<i64>,
}

/// One row of history, newest first.
#[derive(Debug, Clone)]
pub struct HistoryEvent {
    pub track_id: i64,
    pub started_at_ms: i64,
    pub ms_played: i64,
    pub context: Option<String>,
    pub counted: bool,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl Library {
    pub fn set_like(&self, track_id: i64, liked: bool) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        let at = now_ms();
        let changed = if liked {
            tx.execute("INSERT OR IGNORE INTO likes(track_id, liked_at) VALUES (?1, ?2)", params![track_id, at])?
        } else {
            tx.execute("DELETE FROM likes WHERE track_id = ?1", [track_id])?
        };
        if changed > 0 {
            changes::note(&tx, What::Like, track_id, "", at)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// When these tracks were liked (those that are), for Undo.
    pub fn liked_times(conn: &Connection, ids: &[i64]) -> anyhow::Result<Vec<(i64, i64)>> {
        let mut q = conn.prepare("SELECT liked_at FROM likes WHERE track_id = ?1")?;
        let mut out = Vec::new();
        for &id in ids {
            if let Some(at) = q.query_row([id], |r| r.get::<_, i64>(0)).optional()? {
                out.push((id, at));
            }
        }
        Ok(out)
    }

    /// Undo an unlike: the likes come back with the time they were first given.
    pub fn restore_likes(&self, likes: &[(i64, i64)]) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        for (id, at) in likes {
            tx.execute("INSERT OR REPLACE INTO likes(track_id, liked_at) VALUES (?1, ?2)", params![id, at])?;
            changes::note(&tx, What::Like, *id, "", now_ms())?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn likes(conn: &Connection) -> anyhow::Result<HashSet<i64>> {
        let mut q = conn.prepare("SELECT track_id FROM likes")?;
        let ids = q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// Liked tracks, oldest like first.
    pub fn likes_in_order(conn: &Connection) -> anyhow::Result<Vec<i64>> {
        let mut q = conn.prepare("SELECT track_id FROM likes ORDER BY liked_at, track_id")?;
        let ids = q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// Counted plays and last play time of every track that has any.
    pub fn play_stats(conn: &Connection) -> anyhow::Result<HashMap<i64, PlayStats>> {
        let mut q = conn.prepare(
            "SELECT track_id, SUM(counted), MAX(started_at) FROM play_events GROUP BY track_id",
        )?;
        let rows = q.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, PlayStats { plays: r.get(1)?, last_played_ms: r.get(2)? }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The most recent playbacks (any length), newest first.
    pub fn history(conn: &Connection, limit: usize) -> anyhow::Result<Vec<HistoryEvent>> {
        let mut q = conn.prepare(
            "SELECT track_id, started_at, ms_played, context, counted FROM play_events
             ORDER BY started_at DESC LIMIT ?1",
        )?;
        let rows = q.query_map([limit as i64], |r| {
            Ok(HistoryEvent {
                track_id: r.get(0)?,
                started_at_ms: r.get(1)?,
                ms_played: r.get(2)?,
                context: r.get(3)?,
                counted: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Custom cover image for a playlist (path relative to the music folder).
    pub fn playlist_cover(conn: &Connection, playlist_path: &str) -> anyhow::Result<Option<String>> {
        Ok(conn
            .query_row("SELECT file FROM playlist_covers WHERE path = ?1", [playlist_path], |r| r.get(0))
            .optional()?)
    }

    pub fn playlist_covers(conn: &Connection) -> anyhow::Result<HashMap<String, String>> {
        let mut q = conn.prepare("SELECT path, file FROM playlist_covers")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn set_playlist_cover(&self, playlist_path: &str, file: Option<&str>) -> anyhow::Result<()> {
        let conn = self.writer();
        match file {
            Some(f) => conn.execute(
                "INSERT INTO playlist_covers(path, file) VALUES (?1, ?2)
                 ON CONFLICT(path) DO UPDATE SET file = excluded.file",
                params![playlist_path, f],
            )?,
            None => conn.execute("DELETE FROM playlist_covers WHERE path = ?1", [playlist_path])?,
        };
        Ok(())
    }
}
