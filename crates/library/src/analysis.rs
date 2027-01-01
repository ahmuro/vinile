//! Stored audio analysis (computed by `vinile-analysis`; this crate only keeps the numbers).
//!
//! Rows are keyed by `audio_id`, so they follow the audio: re-tagging, renaming or copying a
//! file never asks for a new analysis.

use std::path::PathBuf;

use rusqlite::{Connection, params};

use crate::Library;
use crate::changes::{self, What};

/// The numbers analysis produced for one track.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisData {
    pub embedding: Vec<f32>,
    pub styles: Vec<f32>,
    pub moods: Vec<f32>,
    pub bliss: Option<Vec<f32>>,
}

/// A file that still needs analysing.
#[derive(Debug, Clone)]
pub struct PendingTrack {
    pub track_id: i64,
    pub audio_id: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnalysisCounts {
    /// Distinct audio among the files present.
    pub total: usize,
    /// Analysed at the current version.
    pub done: usize,
    /// Could not be analysed (at the current version).
    pub failed: usize,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn from_blob(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
}

impl Library {
    /// Files present whose audio has no analysis at `version` (one file per distinct audio),
    /// the most played first, so radio is useful early.
    pub fn pending_analysis(&self, version: i64) -> anyhow::Result<Vec<PendingTrack>> {
        let conn = self.reader()?;
        let mut q = conn.prepare(
            "SELECT t.id, t.audio_id, t.path FROM tracks t
             LEFT JOIN analysis a ON a.audio_id = t.audio_id
             LEFT JOIN (SELECT track_id, COUNT(*) AS n FROM play_events WHERE counted = 1 GROUP BY track_id) p ON p.track_id = t.id
             WHERE t.missing_since IS NULL AND t.audio_id IS NOT NULL AND (a.audio_id IS NULL OR a.version < ?1)
             ORDER BY COALESCE(p.n, 0) DESC, t.id",
        )?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for row in q.query_map([version], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
            let (track_id, audio_id, rel) = row?;
            if seen.insert(audio_id.clone()) {
                out.push(PendingTrack { track_id, audio_id, path: self.root.join(rel) });
            }
        }
        Ok(out)
    }

    /// Store a result (or why there is none).
    pub fn save_analysis(&self, audio_id: &str, version: i64, seconds: f64, result: Result<&AnalysisData, &str>) -> anyhow::Result<()> {
        let conn = self.writer();
        match result {
            Ok(d) => conn.execute(
                "INSERT OR REPLACE INTO analysis(audio_id, version, analysed_at, seconds, error, embedding, styles, moods, bliss)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8)",
                params![audio_id, version, now_ms(), seconds, to_blob(&d.embedding), to_blob(&d.styles), to_blob(&d.moods), d.bliss.as_deref().map(to_blob)],
            )?,
            Err(e) => conn.execute(
                "INSERT OR REPLACE INTO analysis(audio_id, version, analysed_at, seconds, error) VALUES (?1, ?2, ?3, NULL, ?4)",
                params![audio_id, version, now_ms(), e],
            )?,
        };
        Ok(())
    }

    /// Forget every result ("Analyse again"), MAEST's too.
    pub fn clear_analysis(&self) -> anyhow::Result<()> {
        let conn = self.writer();
        conn.execute("DELETE FROM analysis", [])?;
        conn.execute("DELETE FROM maest", [])?;
        Ok(())
    }

    /// Files present whose audio is analysed but has no MAEST embedding at `version` (one file
    /// per distinct audio), the most played first.
    pub fn pending_maest(&self, version: i64) -> anyhow::Result<Vec<PendingTrack>> {
        let conn = self.reader()?;
        let mut q = conn.prepare(
            "SELECT t.id, t.audio_id, t.path FROM tracks t
             JOIN analysis a ON a.audio_id = t.audio_id AND a.error IS NULL
             LEFT JOIN maest m ON m.audio_id = t.audio_id
             LEFT JOIN (SELECT track_id, COUNT(*) AS n FROM play_events WHERE counted = 1 GROUP BY track_id) p ON p.track_id = t.id
             WHERE t.missing_since IS NULL AND (m.audio_id IS NULL OR m.version < ?1)
             ORDER BY COALESCE(p.n, 0) DESC, t.id",
        )?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for row in q.query_map([version], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
            let (track_id, audio_id, rel) = row?;
            if seen.insert(audio_id.clone()) {
                out.push(PendingTrack { track_id, audio_id, path: self.root.join(rel) });
            }
        }
        Ok(out)
    }

    /// Store a MAEST embedding (or why there is none).
    pub fn save_maest(&self, audio_id: &str, version: i64, seconds: f64, result: Result<&[f32], &str>) -> anyhow::Result<()> {
        let conn = self.writer();
        match result {
            Ok(e) => conn.execute(
                "INSERT OR REPLACE INTO maest(audio_id, version, analysed_at, seconds, error, embedding) VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
                params![audio_id, version, now_ms(), seconds, to_blob(e)],
            )?,
            Err(e) => conn.execute(
                "INSERT OR REPLACE INTO maest(audio_id, version, analysed_at, seconds, error) VALUES (?1, ?2, ?3, NULL, ?4)",
                params![audio_id, version, now_ms(), e],
            )?,
        };
        Ok(())
    }

    /// MAEST's progress over the analysed audio present: `total` analysed, `done` with an
    /// embedding at `version`, `failed` without one.
    pub fn maest_counts(conn: &Connection, version: i64) -> anyhow::Result<AnalysisCounts> {
        let (total, done, failed) = conn.query_row(
            "SELECT COUNT(*),
                    COUNT(CASE WHEN m.version >= ?1 AND m.error IS NULL THEN 1 END),
                    COUNT(CASE WHEN m.version >= ?1 AND m.error IS NOT NULL THEN 1 END)
             FROM (SELECT DISTINCT t.audio_id FROM tracks t JOIN analysis a ON a.audio_id = t.audio_id AND a.error IS NULL
                   WHERE t.missing_since IS NULL) t
             LEFT JOIN maest m ON m.audio_id = t.audio_id",
            [version],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
        )?;
        Ok(AnalysisCounts { total: total as usize, done: done as usize, failed: failed as usize })
    }

    /// Every present track's MAEST embedding (any version, as [`Self::load_analysis`]).
    pub fn load_maest(conn: &Connection) -> anyhow::Result<std::collections::HashMap<i64, Vec<f32>>> {
        let mut q = conn.prepare(
            "SELECT t.id, m.embedding FROM tracks t JOIN maest m ON m.audio_id = t.audio_id
             WHERE t.missing_since IS NULL AND m.error IS NULL AND m.embedding IS NOT NULL",
        )?;
        let rows = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, from_blob(&r.get::<_, Vec<u8>>(1)?))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn analysis_counts(conn: &Connection, version: i64) -> anyhow::Result<AnalysisCounts> {
        let (total, done, failed) = conn.query_row(
            "SELECT COUNT(*),
                    COUNT(CASE WHEN a.version >= ?1 AND a.error IS NULL THEN 1 END),
                    COUNT(CASE WHEN a.version >= ?1 AND a.error IS NOT NULL THEN 1 END)
             FROM (SELECT DISTINCT audio_id FROM tracks WHERE missing_since IS NULL AND audio_id IS NOT NULL) t
             LEFT JOIN analysis a ON a.audio_id = t.audio_id",
            [version],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
        )?;
        Ok(AnalysisCounts { total: total as usize, done: done as usize, failed: failed as usize })
    }

    /// Every present track with a result (any version: an older one is still useful until the
    /// track is analysed again).
    pub fn load_analysis(conn: &Connection) -> anyhow::Result<Vec<(i64, AnalysisData)>> {
        let mut q = conn.prepare(
            "SELECT t.id, a.embedding, a.styles, a.moods, a.bliss FROM tracks t JOIN analysis a ON a.audio_id = t.audio_id
             WHERE t.missing_since IS NULL AND a.error IS NULL AND a.embedding IS NOT NULL",
        )?;
        let rows = q.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                AnalysisData {
                    embedding: from_blob(&r.get::<_, Vec<u8>>(1)?),
                    styles: r.get::<_, Option<Vec<u8>>>(2)?.map(|b| from_blob(&b)).unwrap_or_default(),
                    moods: r.get::<_, Option<Vec<u8>>>(3)?.map(|b| from_blob(&b)).unwrap_or_default(),
                    bliss: r.get::<_, Option<Vec<u8>>>(4)?.map(|b| from_blob(&b)),
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Files that could not be analysed, with the reason.
    pub fn analysis_failures(conn: &Connection, version: i64) -> anyhow::Result<Vec<(String, String)>> {
        let mut q = conn.prepare(
            "SELECT MIN(t.path), a.error FROM tracks t JOIN analysis a ON a.audio_id = t.audio_id
             WHERE t.missing_since IS NULL AND a.error IS NOT NULL AND a.version >= ?1 GROUP BY a.audio_id ORDER BY 1",
        )?;
        let rows = q.query_map([version], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn mood_exclusions(conn: &Connection) -> anyhow::Result<Vec<(i64, String)>> {
        let mut q = conn.prepare("SELECT track_id, mood FROM mood_exclusions")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// "Not this mood": the track is left out of that mood's radio and playlists.
    pub fn set_mood_exclusion(&self, track_id: i64, mood: &str, excluded: bool) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        let changed = if excluded {
            tx.execute("INSERT OR IGNORE INTO mood_exclusions(track_id, mood) VALUES (?1, ?2)", params![track_id, mood])?
        } else {
            tx.execute("DELETE FROM mood_exclusions WHERE track_id = ?1 AND mood = ?2", params![track_id, mood])?
        };
        if changed > 0 {
            changes::note(&tx, What::Mood, track_id, mood, now_ms())?;
        }
        tx.commit()?;
        Ok(())
    }
}
