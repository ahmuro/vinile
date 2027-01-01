//! When your likes, "not this mood", lyrics timings and Continue playing points last changed.
//!
//! Taking one of them away deletes its row, which leaves nothing to compare with a change made
//! on another device: a like removed here would come back from a phone that still has an older
//! one. So every change you make, a removal too, leaves its time here, and the latest wins.

use rusqlite::{Connection, OptionalExtension, params};

/// What changed, and how `item` tells several on one track apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    Like,
    /// `item`: the mood.
    Mood,
    LyricsOffset,
    /// `item`: the context ("album:42"); not tied to a track (0).
    Resume,
}

impl What {
    fn as_str(self) -> &'static str {
        match self {
            What::Like => "like",
            What::Mood => "mood",
            What::LyricsOffset => "lyrics_offset",
            What::Resume => "resume",
        }
    }
}

/// Note a change made at `at` (unix ms). An earlier one never replaces a later one.
pub fn note(c: &Connection, what: What, track: i64, item: &str, at: i64) -> rusqlite::Result<()> {
    c.prepare_cached(
        "INSERT INTO state_changes(what, track_id, item, at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(what, track_id, item) DO UPDATE SET at = max(at, excluded.at)",
    )?
    .execute(params![what.as_str(), track, item, at])?;
    Ok(())
}

/// When it last changed (unix ms). `None`: never, or before Vinile kept track of it.
pub fn last(c: &Connection, what: What, track: i64, item: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row("SELECT at FROM state_changes WHERE what = ?1 AND track_id = ?2 AND item = ?3", params![what.as_str(), track, item], |r| r.get(0))
        .optional()
}

/// Everything there is now counts as changed at `at`: a restore is about to replace it.
pub(crate) fn note_all(c: &Connection, at: i64) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO state_changes(what, track_id, item, at)
         SELECT what, track_id, item, ?1 FROM (
             SELECT 'like' AS what, track_id, '' AS item FROM likes
             UNION ALL SELECT 'mood', track_id, mood FROM mood_exclusions
             UNION ALL SELECT 'lyrics_offset', track_id, '' FROM lyrics_offsets
             UNION ALL SELECT 'resume', 0, context FROM resume
         ) WHERE true
         ON CONFLICT(what, track_id, item) DO UPDATE SET at = max(at, excluded.at)",
        [at],
    )?;
    Ok(())
}

/// Track `from` became part of track `to` (a replaced file): its changes go along.
pub(crate) fn move_track(c: &Connection, from: i64, to: i64) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO state_changes(what, track_id, item, at)
         SELECT what, ?2, item, at FROM state_changes WHERE track_id = ?1
         ON CONFLICT(what, track_id, item) DO UPDATE SET at = max(at, excluded.at)",
        [from, to],
    )?;
    c.execute("DELETE FROM state_changes WHERE track_id = ?1", [from])?;
    Ok(())
}
