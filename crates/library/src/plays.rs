//! Play history. Every playback is stored as an event (when, how long, from where, how it
//! ended); play counts, skips and "last played" are derived from the events.

use rusqlite::{OptionalExtension, params};

use crate::Library;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Finished,
    /// The user pressed Next.
    Next,
    /// The user went elsewhere (Previous, another track, another context).
    Interrupted,
    Stopped,
}

impl End {
    pub fn as_str(self) -> &'static str {
        match self {
            End::Finished => "finished",
            End::Next => "next",
            End::Interrupted => "interrupted",
            End::Stopped => "stopped",
        }
    }

    pub fn parse(s: &str) -> Option<End> {
        [End::Finished, End::Next, End::Interrupted, End::Stopped].into_iter().find(|e| e.as_str() == s)
    }
}

#[derive(Debug, Clone)]
pub struct PlayEvent {
    pub track_id: i64,
    pub started_at_ms: i64,
    pub ms_played: i64,
    pub duration_ms: Option<i64>,
    pub context: Option<String>,
    pub end: End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub counted: bool,
    pub skipped: bool,
}

/// Minimum track length for a play to count, and the "always counts" listening time.
const MIN_TRACK_MS: i64 = 30_000;
const COUNT_AFTER_MS: i64 = 240_000;

/// The Last.fm rule: a track of at least 30 s counts once played for half its length or 4 min.
/// A skip is pressing Next before 30 s or 20 % of the track, whichever comes first.
pub fn classify(ms_played: i64, duration_ms: Option<i64>, end: End) -> Outcome {
    let counted = match duration_ms {
        Some(d) if d >= MIN_TRACK_MS => ms_played * 2 >= d || ms_played >= COUNT_AFTER_MS,
        Some(_) => false,
        None => ms_played >= COUNT_AFTER_MS,
    };
    let skip_limit = match duration_ms {
        Some(d) => MIN_TRACK_MS.min(d / 5),
        None => MIN_TRACK_MS,
    };
    let skipped = !counted && end == End::Next && ms_played < skip_limit;
    Outcome { counted, skipped }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackStats {
    pub plays: i64,
    pub skips: i64,
    pub first_played_ms: Option<i64>,
    pub last_played_ms: Option<i64>,
}

impl Library {
    /// Tracks heard (counted plays) since `since_ms`: radio leaves them out for a while.
    pub fn played_since(conn: &rusqlite::Connection, since_ms: i64) -> anyhow::Result<std::collections::HashSet<i64>> {
        let mut q = conn.prepare("SELECT DISTINCT track_id FROM play_events WHERE started_at >= ?1 AND counted = 1")?;
        let ids = q.query_map([since_ms], |r| r.get(0))?.collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// Store one playback; returns how it was classified.
    pub fn record_play(&self, e: &PlayEvent) -> anyhow::Result<Outcome> {
        let o = classify(e.ms_played, e.duration_ms, e.end);
        let conn = self.writer();
        conn.execute(
            "INSERT INTO play_events(track_id, started_at, ms_played, duration_ms, context, end_reason, counted, skipped)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![e.track_id, e.started_at_ms, e.ms_played, e.duration_ms, e.context, e.end.as_str(), o.counted, o.skipped],
        )?;
        Ok(o)
    }

    pub fn track_stats(&self, conn: &rusqlite::Connection, track_id: i64) -> anyhow::Result<TrackStats> {
        Ok(conn
            .query_row(
                "SELECT COALESCE(SUM(counted), 0), COALESCE(SUM(skipped), 0),
                        MIN(CASE WHEN counted THEN started_at END), MAX(CASE WHEN counted THEN started_at END)
                 FROM play_events WHERE track_id = ?1",
                [track_id],
                |r| Ok(TrackStats { plays: r.get(0)?, skips: r.get(1)?, first_played_ms: r.get(2)?, last_played_ms: r.get(3)? }),
            )
            .optional()?
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lastfm_rule_and_skips() {
        let min = 60_000;
        // Half of a 3-minute track counts; a bit less does not.
        assert!(classify(90_000, Some(3 * min), End::Finished).counted);
        assert!(!classify(89_000, Some(3 * min), End::Interrupted).counted);
        // 4 minutes of a long track count.
        assert!(classify(4 * min, Some(20 * min), End::Next).counted);
        // Tracks under 30 s never count.
        assert!(!classify(29_000, Some(29_000), End::Finished).counted);
        // Skip: Next before min(30 s, 20 %).
        assert!(classify(10_000, Some(3 * min), End::Next).skipped);
        assert!(!classify(31_000, Some(3 * min), End::Next).skipped);
        assert!(classify(20_000, Some(2 * min), End::Next).skipped); // 20 % of 2 min = 24 s
        assert!(!classify(25_000, Some(2 * min), End::Next).skipped);
        // Only Next is a skip.
        assert!(!classify(5_000, Some(3 * min), End::Interrupted).skipped);
    }
}
