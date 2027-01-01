//! Generated playlists kept for their period (a day or a week), so a mix stays the same
//! through restarts until its next one is due; and where each context was left, for Home →
//! Continue playing. Both are app data, never written to the music folder.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Library;
use crate::changes::{self, What};

/// A generated playlist as made for one period.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredMix {
    /// "discovery", "daily:2", "mood:happy", "genre:12", "decade:1990"…
    pub id: String,
    /// "2026-12-05" for a daily mix, "2026-W49" for a weekly one.
    pub period: String,
    /// Made with audio analysis (one made without it is made again once results arrive).
    pub analysed: bool,
    /// Names that come from the music itself (a daily mix is named by its styles).
    pub title: Option<String>,
    pub subtitle: Option<String>,
    /// Library track ids in play order.
    pub tracks: Vec<i64>,
}

/// Where playback of a context (an album, a playlist, a mix…) stopped.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumePoint {
    pub context: String,
    /// The last track heard.
    pub track_id: i64,
    /// Where in it playback stopped.
    pub position_ms: i64,
    /// It played to its end: carry on with the next one.
    pub finished: bool,
    pub shuffled: bool,
    /// Tracks heard since this context was started (for progress, and what a shuffled
    /// context has left).
    pub heard: Vec<i64>,
    pub updated_at_ms: i64,
}

fn ids_text(ids: &[i64]) -> String {
    ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
}

fn parse_ids(s: &str) -> Vec<i64> {
    s.split(',').filter_map(|t| t.parse().ok()).collect()
}

impl Library {
    pub fn stored_mixes(conn: &Connection) -> anyhow::Result<Vec<StoredMix>> {
        let mut q = conn.prepare("SELECT id, period, analysed, title, subtitle, tracks FROM mixes")?;
        let rows = q.query_map([], |r| {
            Ok(StoredMix {
                id: r.get(0)?,
                period: r.get(1)?,
                analysed: r.get(2)?,
                title: r.get(3)?,
                subtitle: r.get(4)?,
                tracks: parse_ids(&r.get::<_, String>(5)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Keep these mixes (replacing earlier ones with the same id), in one transaction.
    pub fn save_mixes(&self, mixes: &[StoredMix]) -> anyhow::Result<()> {
        if mixes.is_empty() {
            return Ok(());
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        {
            let mut q = tx.prepare(
                "INSERT OR REPLACE INTO mixes(id, period, analysed, title, subtitle, tracks, built_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for m in mixes {
                q.execute(params![m.id, m.period, m.analysed, m.title, m.subtitle, ids_text(&m.tracks), now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Take a track out of a kept mix ("not this mood" from a mood mix).
    pub fn remove_from_mix(&self, id: &str, track_id: i64) -> anyhow::Result<()> {
        let conn = self.writer();
        let tracks: Option<String> = conn.query_row("SELECT tracks FROM mixes WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        if let Some(t) = tracks {
            let kept: Vec<i64> = parse_ids(&t).into_iter().filter(|&x| x != track_id).collect();
            conn.execute("UPDATE mixes SET tracks = ?2 WHERE id = ?1", params![id, ids_text(&kept)])?;
        }
        Ok(())
    }

    /// Drop every kept mix, so all are made afresh (after a history import changed what they
    /// are based on).
    pub fn forget_mixes(&self) -> anyhow::Result<()> {
        self.writer().execute("DELETE FROM mixes", [])?;
        Ok(())
    }

    /// Contexts left part-way, the most recent first.
    pub fn resume_points(conn: &Connection, limit: usize) -> anyhow::Result<Vec<ResumePoint>> {
        let mut q = conn.prepare(
            "SELECT context, track_id, position_ms, finished, shuffled, heard, updated_at FROM resume
             ORDER BY updated_at DESC LIMIT ?1",
        )?;
        let rows = q.query_map([limit as i64], |r| {
            Ok(ResumePoint {
                context: r.get(0)?,
                track_id: r.get(1)?,
                position_ms: r.get(2)?,
                finished: r.get(3)?,
                shuffled: r.get(4)?,
                heard: parse_ids(&r.get::<_, String>(5)?),
                updated_at_ms: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn resume_point(conn: &Connection, context: &str) -> anyhow::Result<Option<ResumePoint>> {
        Ok(conn
            .query_row(
                "SELECT context, track_id, position_ms, finished, shuffled, heard, updated_at FROM resume WHERE context = ?1",
                [context],
                |r| {
                    Ok(ResumePoint {
                        context: r.get(0)?,
                        track_id: r.get(1)?,
                        position_ms: r.get(2)?,
                        finished: r.get(3)?,
                        shuffled: r.get(4)?,
                        heard: parse_ids(&r.get::<_, String>(5)?),
                        updated_at_ms: r.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn save_resume_point(&self, p: &ResumePoint) -> anyhow::Result<()> {
        self.writer().execute(
            "INSERT OR REPLACE INTO resume(context, track_id, position_ms, finished, shuffled, heard, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![p.context, p.track_id, p.position_ms, p.finished, p.shuffled, ids_text(&p.heard), p.updated_at_ms],
        )?;
        Ok(())
    }

    /// The context was played to its end, or started again from the top.
    pub fn forget_resume_point(&self, context: &str) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        if tx.execute("DELETE FROM resume WHERE context = ?1", [context])? > 0 {
            let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
            changes::note(&tx, What::Resume, 0, context, at)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Every counted play (track, when), oldest first: what the mixes learn your taste from.
    pub fn counted_plays(conn: &Connection) -> anyhow::Result<Vec<(i64, i64)>> {
        let mut q = conn.prepare("SELECT track_id, started_at FROM play_events WHERE counted = 1 ORDER BY started_at")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Tracks heard at all (any length, imported plays too) since `since_ms`.
    pub fn heard_since(conn: &Connection, since_ms: i64) -> anyhow::Result<std::collections::HashSet<i64>> {
        let mut q = conn.prepare("SELECT DISTINCT track_id FROM play_events WHERE started_at >= ?1")?;
        let ids = q.query_map([since_ms], |r| r.get(0))?.collect::<Result<_, _>>()?;
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib() -> (tempfile::TempDir, std::sync::Arc<Library>) {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        let (lib, _rx) = Library::open(&music, crate::AppPaths::under(&dir.path().join("app")), crate::Options::default()).unwrap();
        (dir, lib)
    }

    #[test]
    fn mixes_are_kept_and_replaced() {
        let (_d, lib) = lib();
        let m = StoredMix { id: "mood:happy".into(), period: "2026-12-05".into(), analysed: true, title: None, subtitle: None, tracks: vec![3, 1, 2] };
        lib.save_mixes(std::slice::from_ref(&m)).unwrap();
        let conn = lib.reader().unwrap();
        assert_eq!(Library::stored_mixes(&conn).unwrap(), vec![m.clone()]);
        let newer = StoredMix { period: "2026-12-06".into(), tracks: vec![9], ..m };
        lib.save_mixes(std::slice::from_ref(&newer)).unwrap();
        assert_eq!(Library::stored_mixes(&conn).unwrap(), vec![newer]);
        lib.remove_from_mix("mood:happy", 9).unwrap();
        assert!(Library::stored_mixes(&conn).unwrap()[0].tracks.is_empty());
        lib.forget_mixes().unwrap();
        assert!(Library::stored_mixes(&conn).unwrap().is_empty());
    }

    #[test]
    fn resume_points_round_trip() {
        let (_d, lib) = lib();
        let p = ResumePoint { context: "album:4".into(), track_id: 7, position_ms: 61_000, finished: false, shuffled: true, heard: vec![5, 7], updated_at_ms: 10 };
        lib.save_resume_point(&p).unwrap();
        lib.save_resume_point(&ResumePoint { context: "playlist:1".into(), updated_at_ms: 20, ..p.clone() }).unwrap();
        let conn = lib.reader().unwrap();
        let all = Library::resume_points(&conn, 10).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].context, "playlist:1", "newest first");
        assert_eq!(Library::resume_point(&conn, "album:4").unwrap(), Some(p));
        lib.forget_resume_point("album:4").unwrap();
        assert_eq!(Library::resume_point(&conn, "album:4").unwrap(), None);
    }
}
