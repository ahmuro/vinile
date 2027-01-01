//! SQLite schema and connections (WAL; one writer, any number of readers).
//!
//! V1 holds data derived from the music files (it can always be rebuilt by a rescan). Later
//! migrations add user state (plays, likes…), which is what backup/restore exports.

use std::path::Path;

use rusqlite::Connection;
use rusqlite_migration::{Migrations, M};

const V1: &str = r#"
CREATE TABLE artists (
    id      INTEGER PRIMARY KEY,
    name    TEXT NOT NULL,
    norm    TEXT NOT NULL UNIQUE,
    mbid    TEXT
);
CREATE TABLE genres (
    id      INTEGER PRIMARY KEY,
    name    TEXT NOT NULL,
    norm    TEXT NOT NULL UNIQUE
);
CREATE TABLE albums (
    id                  INTEGER PRIMARY KEY,
    key                 TEXT NOT NULL UNIQUE,
    title               TEXT NOT NULL,
    artist_id           INTEGER REFERENCES artists(id),
    artist_display      TEXT NOT NULL,
    compilation         INTEGER NOT NULL DEFAULT 0,
    mb_release_group_id TEXT
);
CREATE TABLE artwork (
    hash    TEXT PRIMARY KEY,
    width   INTEGER NOT NULL,
    height  INTEGER NOT NULL,
    tint    TEXT NOT NULL,
    accent  TEXT NOT NULL
);
CREATE TABLE tracks (
    id                  INTEGER PRIMARY KEY,
    path                TEXT NOT NULL UNIQUE,   -- relative to the library root, '/'-separated
    path_nfc            TEXT NOT NULL,          -- NFC form, for matching playlist entries
    size                INTEGER NOT NULL,
    mtime_ns            INTEGER NOT NULL,
    inode               INTEGER NOT NULL,
    audio_id            TEXT,
    title               TEXT NOT NULL,
    artist_display      TEXT NOT NULL,
    album_id            INTEGER REFERENCES albums(id),
    genre_id            INTEGER REFERENCES genres(id),
    track_no            INTEGER,
    track_total         INTEGER,
    disc_no             INTEGER,
    disc_total          INTEGER,
    year                INTEGER,
    original_year       INTEGER,
    duration_ms         INTEGER NOT NULL,
    codec               TEXT NOT NULL,
    lossless            INTEGER NOT NULL,
    sample_rate         INTEGER,
    bit_depth           INTEGER,
    channels            INTEGER,
    bitrate             INTEGER,
    composer            TEXT,
    isrc                TEXT,
    mb_recording_id     TEXT,
    mb_release_group_id TEXT,
    rg_track_gain       REAL,
    rg_track_peak       REAL,
    rg_album_gain       REAL,
    rg_album_peak       REAL,
    lyrics              INTEGER NOT NULL DEFAULT 0, -- 0 none, 1 plain, 2 synced (embedded)
    art_hash            TEXT REFERENCES artwork(hash),
    added_at            INTEGER NOT NULL,           -- unix seconds
    updated_at          INTEGER NOT NULL,
    missing_since       INTEGER                     -- file vanished; kept so history survives
);
CREATE INDEX tracks_audio_id ON tracks(audio_id);
CREATE INDEX tracks_path_nfc ON tracks(path_nfc);
CREATE INDEX tracks_album    ON tracks(album_id);
CREATE INDEX tracks_genre    ON tracks(genre_id);
CREATE TABLE track_artists (
    track_id    INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    artist_id   INTEGER NOT NULL REFERENCES artists(id),
    featured    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (track_id, position)
);
CREATE INDEX track_artists_artist ON track_artists(artist_id);
CREATE TABLE playlists (
    id              INTEGER PRIMARY KEY,
    path            TEXT NOT NULL UNIQUE,  -- relative to the library root
    title           TEXT NOT NULL,
    mtime_ns        INTEGER NOT NULL,
    content_hash    TEXT NOT NULL
);
CREATE TABLE playlist_entries (
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    location    TEXT NOT NULL,
    track_id    INTEGER REFERENCES tracks(id) ON DELETE SET NULL,
    PRIMARY KEY (playlist_id, position)
);
CREATE INDEX playlist_entries_track ON playlist_entries(track_id);
"#;

/// V2: user state starts here: play history (one row per playback, counts are derived).
const V2: &str = r#"
CREATE TABLE play_events (
    id          INTEGER PRIMARY KEY,
    track_id    INTEGER NOT NULL REFERENCES tracks(id),
    started_at  INTEGER NOT NULL,   -- unix ms
    ms_played   INTEGER NOT NULL,   -- audio actually heard (seeked-over parts excluded)
    duration_ms INTEGER,
    context     TEXT,               -- e.g. "album:42", "playlist:7", "radio:…"
    end_reason  TEXT NOT NULL,      -- finished | next | interrupted | stopped
    counted     INTEGER NOT NULL,   -- counts as a play (Last.fm rule)
    skipped     INTEGER NOT NULL    -- a skip (Next before 30 s / 20 %)
);
CREATE INDEX play_events_track ON play_events(track_id, started_at);
CREATE INDEX play_events_time ON play_events(started_at);
"#;

/// V3: likes, and custom playlist covers (keyed by playlist path, so they survive a rescan).
const V3: &str = r#"
CREATE TABLE likes (
    track_id    INTEGER PRIMARY KEY REFERENCES tracks(id),
    liked_at    INTEGER NOT NULL      -- unix ms
);
CREATE TABLE playlist_covers (
    path        TEXT PRIMARY KEY,     -- playlist path relative to the music folder
    file        TEXT NOT NULL         -- image file in the app's data folder
);
"#;

/// V4: online data. Lyrics fetched from LRCLIB (never written to the files), per-track lyrics
/// offsets, artist pictures (in the artwork cache) and the scrobble queue.
const V4: &str = r#"
CREATE TABLE lyrics (
    track_id     INTEGER PRIMARY KEY REFERENCES tracks(id),
    source       TEXT NOT NULL,        -- 'lrclib'
    synced       TEXT,
    plain        TEXT,
    instrumental INTEGER NOT NULL DEFAULT 0,
    found        INTEGER NOT NULL,     -- 0: looked up, nothing there (retried after a while)
    fetched_at   INTEGER NOT NULL      -- unix ms
);
CREATE TABLE lyrics_offsets (
    track_id     INTEGER PRIMARY KEY REFERENCES tracks(id),
    offset_ms    INTEGER NOT NULL
);
CREATE TABLE artist_images (
    artist_id    INTEGER PRIMARY KEY REFERENCES artists(id),
    hash         TEXT REFERENCES artwork(hash),   -- NULL: nothing found
    source       TEXT NOT NULL,        -- deezer | wikidata | user | none
    url          TEXT,
    banner       TEXT,                 -- wide background (fanart.tv), a file in the cache
    fetched_at   INTEGER NOT NULL
);
CREATE TABLE scrobbles (
    id           INTEGER PRIMARY KEY,
    artist       TEXT NOT NULL,
    title        TEXT NOT NULL,
    album        TEXT NOT NULL,
    album_artist TEXT NOT NULL,
    duration     INTEGER,
    track_number INTEGER,
    timestamp    INTEGER NOT NULL,     -- unix seconds, when playback started
    attempts     INTEGER NOT NULL DEFAULT 0
);
"#;

/// V5: scrobbles are queued per service (Last.fm, Libre.fm, ListenBrainz). Rows queued before
/// were all for Last.fm.
const V5: &str = r#"
ALTER TABLE scrobbles ADD COLUMN service TEXT NOT NULL DEFAULT 'lastfm';
CREATE INDEX scrobbles_service ON scrobbles(service, timestamp);
"#;

/// V6: audio analysis, keyed by the audio identity, so re-tagging or renaming a file never
/// analyses it again (two copies of the same audio share one row). Plus moods the user says a
/// track is not ("not this mood"), which is user state.
const V6: &str = r#"
CREATE TABLE analysis (
    audio_id    TEXT PRIMARY KEY,
    version     INTEGER NOT NULL,   -- pipeline version (vinile_analysis::VERSION)
    analysed_at INTEGER NOT NULL,   -- unix ms
    seconds     REAL,               -- audio analysed (long files: the first 15 min)
    error       TEXT,               -- could not be analysed; not retried until the version changes
    embedding   BLOB,               -- 1280 × f32 LE: Discogs-EffNet, mean over the track
    styles      BLOB,               -- 400 × f32 LE: Discogs style activations
    moods       BLOB,               -- 8 × f32 LE: happy sad relaxed aggressive party danceable acoustic electronic
    bliss       BLOB                -- bliss features, f32 LE (NULL: bliss could not tell)
);
CREATE TABLE mood_exclusions (
    track_id    INTEGER NOT NULL REFERENCES tracks(id),
    mood        TEXT NOT NULL,
    PRIMARY KEY (track_id, mood)
);
"#;

/// V7: MAEST embeddings (the similarity pass that follows analysis), also by audio identity.
const V7: &str = r#"
CREATE TABLE maest (
    audio_id    TEXT PRIMARY KEY,
    version     INTEGER NOT NULL,   -- vinile_analysis::maest::VERSION
    analysed_at INTEGER NOT NULL,   -- unix ms
    seconds     REAL,
    error       TEXT,               -- could not be done; not retried until the version changes
    embedding   BLOB                -- 1536 × f32 LE: class token and patch-token average, mean over the track
);
"#;

/// V8: generated playlists kept for their period (a day or a week), and where each context
/// was left (Home → Continue playing).
const V8: &str = r#"
CREATE TABLE mixes (
    id          TEXT PRIMARY KEY,   -- "discovery", "daily:2", "mood:happy", "genre:12", "decade:1990"…
    period      TEXT NOT NULL,      -- "2026-12-05" (daily) or "2026-W49" (weekly)
    analysed    INTEGER NOT NULL,   -- made with analysis results (made again once they arrive)
    title       TEXT,               -- names that come from the music (daily mixes)
    subtitle    TEXT,
    tracks      TEXT NOT NULL,      -- track ids in play order, comma-separated
    built_at    INTEGER NOT NULL    -- unix ms
);
CREATE TABLE resume (
    context     TEXT PRIMARY KEY,   -- "album:42", "playlist:7", "mix:discovery"…
    track_id    INTEGER NOT NULL,   -- the last track heard
    position_ms INTEGER NOT NULL,   -- where in it playback stopped
    finished    INTEGER NOT NULL,   -- it played to its end (carry on with the next one)
    shuffled    INTEGER NOT NULL,
    heard       TEXT NOT NULL,      -- track ids heard since the context was started
    updated_at  INTEGER NOT NULL    -- unix ms
);
"#;

/// V9: files replaced by a new version (an MP3 by a FLAC). The track keeps its id and plays
/// from the new file; the log keeps what it was, for the list in Insights and for Undo. Files
/// said not to be the same song are remembered so they aren't matched again.
const V9: &str = r#"
CREATE TABLE replacements (
    id              INTEGER PRIMARY KEY,
    track_id        INTEGER NOT NULL,   -- the track that now plays from the new file
    old_path        TEXT NOT NULL,
    old_audio_id    TEXT,
    old_codec       TEXT NOT NULL,
    old_lossless    INTEGER NOT NULL,
    old_sample_rate INTEGER,
    old_bit_depth   INTEGER,
    old_bitrate     INTEGER,
    old_size        INTEGER NOT NULL,
    old_duration_ms INTEGER NOT NULL,
    new_path        TEXT NOT NULL,
    new_audio_id    TEXT,
    absorbed_id     INTEGER,            -- the id the new file had as a track of its own
    moved_plays     TEXT NOT NULL,      -- its play events, now on the track (ids, comma-separated)
    moved_like      INTEGER NOT NULL,   -- its like moved to the track
    playlists       TEXT NOT NULL,      -- playlists rewritten to the new file (paths, newline-separated)
    how             TEXT NOT NULL,      -- auto | confirmed | manual
    at              INTEGER NOT NULL,   -- unix ms
    undone_at       INTEGER
);
CREATE INDEX replacements_track ON replacements(track_id);
CREATE TABLE replacement_rejects (
    track_id    INTEGER NOT NULL,       -- the track whose file went missing
    audio_id    TEXT NOT NULL,          -- a file said not to be the same song
    PRIMARY KEY (track_id, audio_id)
);
"#;

/// Probable duplicates the user checked: each pair of a group (a < b). A group stays hidden
/// while every pair in it is here, so another copy turning up shows it again.
const V10: &str = r#"
CREATE TABLE duplicate_dismissals (
    a   INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    b   INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    at  INTEGER NOT NULL,           -- unix ms
    PRIMARY KEY (a, b),
    CHECK (a < b)
);
CREATE INDEX duplicate_dismissals_b ON duplicate_dismissals(b);
"#;

/// V11: plays by track with `counted` too, so each track's play count is read from the
/// index alone (the library snapshot: 93 ms → 12 ms with 140,000 plays).
const V11: &str = r#"
DROP INDEX play_events_track;
CREATE INDEX play_events_track ON play_events(track_id, started_at, counted);
"#;

/// V12: what sync with a phone needs. When likes and the like last changed, removals included
/// (see [`crate::changes`]); an id for each playlist that stays through renames and is never
/// given to another one, as row ids are; and the phones paired, with how far each has got.
const V12: &str = r#"
CREATE TABLE state_changes (
    what        TEXT NOT NULL,              -- like | mood | lyrics_offset | resume
    track_id    INTEGER NOT NULL,           -- 0 for resume
    item        TEXT NOT NULL DEFAULT '',   -- the mood, or the context for resume
    at          INTEGER NOT NULL,           -- unix ms
    PRIMARY KEY (what, track_id, item)
);
ALTER TABLE playlists ADD COLUMN uid TEXT;
UPDATE playlists SET uid = lower(hex(randomblob(16)));
CREATE UNIQUE INDEX playlists_uid ON playlists(uid);
CREATE TABLE devices (
    id          TEXT PRIMARY KEY,           -- the phone's public key
    name        TEXT NOT NULL DEFAULT '',
    address     TEXT NOT NULL DEFAULT '',   -- where it was last reached
    selection   TEXT NOT NULL DEFAULT '',   -- what to copy to it (JSON)
    last_change INTEGER NOT NULL DEFAULT 0, -- the last of its changes this library includes
    told        TEXT NOT NULL DEFAULT '',   -- the tracks it was last told are here (ids)
    paired_at   INTEGER NOT NULL DEFAULT 0, -- unix ms; 0: not paired (any more)
    synced_at   INTEGER
);
CREATE TABLE device_playlists (             -- playlists its changes name by another id
    device      TEXT NOT NULL,
    uid         TEXT NOT NULL,
    now         TEXT NOT NULL,              -- the uid of the playlist it became part of
    through     INTEGER NOT NULL DEFAULT 0, -- its changes up to this one are in it already
    PRIMARY KEY (device, uid)
);
CREATE TABLE device_waiting (               -- its changes to tracks that aren't here (yet)
    device      TEXT NOT NULL,
    n           INTEGER NOT NULL,
    change      TEXT NOT NULL,              -- JSON
    PRIMARY KEY (device, n)
);
"#;

/// V13: what Settings → Phone shows of a phone while it isn't there.
const V13: &str = r#"
ALTER TABLE devices ADD COLUMN room INTEGER;                    -- bytes it has for songs: free, or taken by them already
ALTER TABLE devices ADD COLUMN last TEXT NOT NULL DEFAULT '';   -- how the last sync went (JSON)
"#;

/// The version this Vinile's database has.
pub const VERSION: i64 = 13;

fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(V1),
        M::up(V2),
        M::up(V3),
        M::up(V4),
        M::up(V5),
        M::up(V6),
        M::up(V7),
        M::up(V8),
        M::up(V9),
        M::up(V10),
        M::up(V11),
        M::up(V12),
        M::up(V13),
    ])
}

fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(())
}

/// Open (and migrate) the writer connection.
pub fn open_writer(path: &Path) -> anyhow::Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut conn = Connection::open(path)?;
    configure(&conn)?;
    migrations().to_latest(&mut conn)?;
    Ok(conn)
}

/// A read-only connection for UI queries.
pub fn open_reader(path: &Path) -> anyhow::Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "query_only", "ON")?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    #[test]
    fn migrations_are_valid() {
        super::migrations().validate().unwrap();
        let mut c = rusqlite::Connection::open_in_memory().unwrap();
        super::migrations().to_latest(&mut c).unwrap();
        assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), super::VERSION);
    }

    #[test]
    fn playlists_from_before_get_an_id_each() {
        let mut c = rusqlite::Connection::open_in_memory().unwrap();
        super::migrations().to_version(&mut c, 11).unwrap();
        c.execute_batch(
            "INSERT INTO playlists(path, title, mtime_ns, content_hash) VALUES ('a.m3u8', 'A', 0, ''), ('b.m3u8', 'B', 0, ''), ('c.m3u8', 'C', 0, '')",
        )
        .unwrap();
        super::migrations().to_latest(&mut c).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(DISTINCT uid) FROM playlists WHERE length(uid) = 32", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 3);
    }
}
