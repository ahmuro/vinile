//! Storage for online data: lyrics fetched from LRCLIB, lyrics timing offsets, artist pictures
//! (rendered into the artwork cache like covers) and the scrobble queue. Plus imports of
//! play counts from Last.fm history.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Library;
use crate::changes::{self, What};
use crate::artwork::ArtInfo;
use crate::palette::Palette;

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Debug, Clone, Default)]
pub struct CachedLyrics {
    pub synced: Option<String>,
    pub plain: Option<String>,
    pub instrumental: bool,
    /// false: looked up and nothing was there.
    pub found: bool,
    pub fetched_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct ArtistImageRow {
    pub artist_id: i64,
    /// Artwork hash; `None` when nothing was found.
    pub hash: Option<String>,
    pub tint: Option<String>,
    pub accent: Option<String>,
    pub source: String,
    pub banner: Option<String>,
    pub fetched_at_ms: i64,
}

/// An artist still without a picture (or whose last attempt is old enough to retry).
#[derive(Debug, Clone)]
pub struct ArtistToFetch {
    pub artist_id: i64,
    pub name: String,
    pub mbid: Option<String>,
    pub tracks: i64,
}

#[derive(Debug, Clone, Default)]
pub struct QueuedScrobble {
    pub id: i64,
    pub artist: String,
    pub title: String,
    pub album: String,
    pub album_artist: String,
    pub duration_secs: Option<u32>,
    pub track_number: Option<u32>,
    pub timestamp: i64,
    pub attempts: i64,
}

impl Library {
    // ------------------------------------------------------------------ lyrics

    pub fn cached_lyrics(conn: &Connection, track_id: i64) -> anyhow::Result<Option<CachedLyrics>> {
        Ok(conn
            .query_row(
                "SELECT synced, plain, instrumental, found, fetched_at FROM lyrics WHERE track_id = ?1",
                [track_id],
                |r| {
                    Ok(CachedLyrics {
                        synced: r.get(0)?,
                        plain: r.get(1)?,
                        instrumental: r.get(2)?,
                        found: r.get(3)?,
                        fetched_at_ms: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// Remember what LRCLIB returned (or that it had nothing).
    pub fn store_lyrics(&self, track_id: i64, l: &CachedLyrics) -> anyhow::Result<()> {
        let conn = self.writer();
        conn.execute(
            "INSERT OR REPLACE INTO lyrics(track_id, source, synced, plain, instrumental, found, fetched_at)
             VALUES (?1, 'lrclib', ?2, ?3, ?4, ?5, ?6)",
            params![track_id, l.synced, l.plain, l.instrumental, l.found, now_ms()],
        )?;
        Ok(())
    }

    pub fn lyrics_offset(conn: &Connection, track_id: i64) -> anyhow::Result<i64> {
        Ok(conn
            .query_row("SELECT offset_ms FROM lyrics_offsets WHERE track_id = ?1", [track_id], |r| r.get(0))
            .optional()?
            .unwrap_or(0))
    }

    pub fn set_lyrics_offset(&self, track_id: i64, offset_ms: i64) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        if Self::lyrics_offset(&tx, track_id)? == offset_ms {
            return Ok(());
        }
        if offset_ms == 0 {
            tx.execute("DELETE FROM lyrics_offsets WHERE track_id = ?1", [track_id])?;
        } else {
            tx.execute(
                "INSERT OR REPLACE INTO lyrics_offsets(track_id, offset_ms) VALUES (?1, ?2)",
                params![track_id, offset_ms],
            )?;
        }
        changes::note(&tx, What::LyricsOffset, track_id, "", now_ms())?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------------ artist pictures

    pub fn artist_images(conn: &Connection) -> anyhow::Result<Vec<ArtistImageRow>> {
        let mut q = conn.prepare(
            "SELECT i.artist_id, i.hash, w.tint, w.accent, i.source, i.banner, i.fetched_at
             FROM artist_images i LEFT JOIN artwork w ON w.hash = i.hash",
        )?;
        let rows = q
            .query_map([], |r| {
                Ok(ArtistImageRow {
                    artist_id: r.get(0)?,
                    hash: r.get(1)?,
                    tint: r.get(2)?,
                    accent: r.get(3)?,
                    source: r.get(4)?,
                    banner: r.get(5)?,
                    fetched_at_ms: r.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Artists with tracks and no picture yet; those not found before are retried after
    /// `retry_after_ms`. Most-played-in-library first.
    pub fn artists_to_fetch(conn: &Connection, retry_after_ms: i64) -> anyhow::Result<Vec<ArtistToFetch>> {
        let cutoff = now_ms() - retry_after_ms;
        let mut q = conn.prepare(
            "SELECT a.id, a.name, a.mbid, COUNT(ta.track_id) AS n
             FROM artists a
             JOIN track_artists ta ON ta.artist_id = a.id
             JOIN tracks t ON t.id = ta.track_id AND t.missing_since IS NULL
             LEFT JOIN artist_images i ON i.artist_id = a.id
             WHERE i.artist_id IS NULL OR (i.hash IS NULL AND i.source = 'none' AND i.fetched_at < ?1)
             GROUP BY a.id ORDER BY n DESC",
        )?;
        let rows = q
            .query_map([cutoff], |r| Ok(ArtistToFetch { artist_id: r.get(0)?, name: r.get(1)?, mbid: r.get(2)?, tracks: r.get(3)? }))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn artist_mbid(conn: &Connection, artist_id: i64) -> anyhow::Result<Option<String>> {
        Ok(conn.query_row("SELECT mbid FROM artists WHERE id = ?1", [artist_id], |r| r.get(0)).optional()?.flatten())
    }

    /// Record a picture (already rendered into the artwork cache), or that none was found.
    pub fn save_artist_image(&self, artist_id: i64, found: Option<(&ArtInfo, &str, &str)>) -> anyhow::Result<()> {
        let conn = self.writer();
        match found {
            Some((info, source, url)) => {
                conn.execute(
                    "INSERT OR REPLACE INTO artwork(hash, width, height, tint, accent) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![info.hash, info.width, info.height, Palette::hex(info.palette.tint), Palette::hex(info.palette.accent)],
                )?;
                conn.execute(
                    "INSERT INTO artist_images(artist_id, hash, source, url, fetched_at) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(artist_id) DO UPDATE SET hash = ?2, source = ?3, url = ?4, fetched_at = ?5",
                    params![artist_id, info.hash, source, url, now_ms()],
                )?;
            }
            None => {
                conn.execute(
                    "INSERT INTO artist_images(artist_id, hash, source, fetched_at) VALUES (?1, NULL, 'none', ?2)
                     ON CONFLICT(artist_id) DO UPDATE SET hash = NULL, source = 'none', url = NULL, fetched_at = ?2",
                    params![artist_id, now_ms()],
                )?;
            }
        }
        Ok(())
    }

    /// Artists with tracks, a MusicBrainz ID and a picture lookup behind them, not checked for a
    /// fanart.tv background yet (`banner` NULL; `''` means none was there). Most tracks first.
    pub fn artists_without_banner(conn: &Connection) -> anyhow::Result<Vec<(i64, String)>> {
        let mut q = conn.prepare(
            "SELECT a.id, a.mbid, COUNT(ta.track_id) AS n
             FROM artists a
             JOIN track_artists ta ON ta.artist_id = a.id
             JOIN tracks t ON t.id = ta.track_id AND t.missing_since IS NULL
             JOIN artist_images i ON i.artist_id = a.id
             WHERE a.mbid IS NOT NULL AND a.mbid != '' AND i.banner IS NULL
             GROUP BY a.id ORDER BY n DESC",
        )?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Ask fanart.tv again for artists it had no background for.
    pub fn forget_banner_misses(&self) -> anyhow::Result<()> {
        let conn = self.writer();
        conn.execute("UPDATE artist_images SET banner = NULL WHERE banner = ''", [])?;
        Ok(())
    }

    /// The background's file name; `Some("")`: fanart.tv has none for this artist.
    pub fn set_artist_banner(&self, artist_id: i64, file: Option<&str>) -> anyhow::Result<()> {
        let conn = self.writer();
        conn.execute("UPDATE artist_images SET banner = ?2 WHERE artist_id = ?1", params![artist_id, file])?;
        Ok(())
    }

    /// Forget an artist's picture so it is looked up again (or after removing a custom one).
    pub fn forget_artist_image(&self, artist_id: i64) -> anyhow::Result<()> {
        let conn = self.writer();
        conn.execute("DELETE FROM artist_images WHERE artist_id = ?1", [artist_id])?;
        Ok(())
    }

    // ------------------------------------------------------------------ scrobbles

    /// Queue a play for each of these services (`lastfm`, `librefm`, `listenbrainz`).
    pub fn queue_scrobble(&self, s: &QueuedScrobble, services: &[&str]) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        for service in services {
            tx.execute(
                "INSERT INTO scrobbles(artist, title, album, album_artist, duration, track_number, timestamp, service)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![s.artist, s.title, s.album, s.album_artist, s.duration_secs, s.track_number, s.timestamp, service],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn queued_scrobbles(conn: &Connection, service: &str, limit: usize) -> anyhow::Result<Vec<QueuedScrobble>> {
        let mut q = conn.prepare(
            "SELECT id, artist, title, album, album_artist, duration, track_number, timestamp, attempts
             FROM scrobbles WHERE service = ?2 ORDER BY timestamp LIMIT ?1",
        )?;
        let rows = q
            .query_map(params![limit as i64, service], |r| {
                Ok(QueuedScrobble {
                    id: r.get(0)?,
                    artist: r.get(1)?,
                    title: r.get(2)?,
                    album: r.get(3)?,
                    album_artist: r.get(4)?,
                    duration_secs: r.get(5)?,
                    track_number: r.get(6)?,
                    timestamp: r.get(7)?,
                    attempts: r.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn queued_scrobble_count(conn: &Connection, service: &str) -> anyhow::Result<i64> {
        Ok(conn.query_row("SELECT COUNT(*) FROM scrobbles WHERE service = ?1", [service], |r| r.get(0))?)
    }

    pub fn remove_scrobbles(&self, ids: &[i64]) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM scrobbles WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn bump_scrobble_attempts(&self, ids: &[i64]) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        for id in ids {
            tx.execute("UPDATE scrobbles SET attempts = attempts + 1 WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------------ history import

    /// The first play recorded by Vinile itself (imports stop before it, so nothing is
    /// counted twice).
    pub fn first_own_play_ms(conn: &Connection) -> anyhow::Result<Option<i64>> {
        Ok(conn.query_row("SELECT MIN(started_at) FROM play_events WHERE end_reason != 'imported'", [], |r| r.get(0))?)
    }

    pub fn imported_play_count(conn: &Connection) -> anyhow::Result<i64> {
        Ok(conn.query_row("SELECT COUNT(*) FROM play_events WHERE end_reason = 'imported'", [], |r| r.get(0))?)
    }

    /// Add plays from a Last.fm or Libre.fm history: (track id, started at ms, duration ms). Plays already
    /// imported (same track and time) are skipped.
    pub fn import_plays(&self, plays: &[(i64, i64, Option<i64>)]) -> anyhow::Result<usize> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        let mut added = 0;
        for (track, at, dur) in plays {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM play_events WHERE track_id = ?1 AND started_at = ?2)",
                params![track, at],
                |r| r.get(0),
            )?;
            if exists {
                continue;
            }
            tx.execute(
                "INSERT INTO play_events(track_id, started_at, ms_played, duration_ms, context, end_reason, counted, skipped)
                 VALUES (?1, ?2, ?3, ?3, 'lastfm', 'imported', 1, 0)",
                params![track, at, dur.unwrap_or(0)],
            )?;
            added += 1;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Remove every imported play (undo an import).
    pub fn remove_imported_plays(&self) -> anyhow::Result<usize> {
        let conn = self.writer();
        Ok(conn.execute("DELETE FROM play_events WHERE end_reason = 'imported'", [])?)
    }
}
