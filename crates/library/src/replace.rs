//! A file replaced by a new version (an old MP3 by a FLAC from Bandcamp). The track keeps its
//! id, so its plays, likes, lyrics, place in playlists, Continue playing and the rest stay with
//! it, and it plays from the new file. Analysis follows the audio, so the new file is analysed
//! again.
//!
//! The scanner looks for these when a track's file goes missing or a new file turns up (in
//! either order, in one scan or days apart):
//! * **strong match**, done at once and logged (the app says so and offers Undo): durations
//!   within 3 s and either the same MusicBrainz recording, or the same artist, title, album and
//!   track number; exactly one candidate on each side;
//! * **weaker match**, suggested in Insights, never done on its own: the same artist and title,
//!   give or take a "(Remastered)", with durations within 10 s; or a **renamed version**: the
//!   same artist, durations within 1 s, and titles (without such notes) sharing more than half
//!   their words ("…a Cup of Coffee or Something" and "…a coffee or something").
//!
//! Audio files are never touched: only playlists naming the old file are rewritten to the new
//! one (when playlist repair is on), as for renames.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use vinile_playlists::{Playlist, location_for, resolve_location};

use crate::Library;
use crate::model::norm;
use crate::sync::{nfc, stat};

const STRONG_MS: i64 = 3_000;
const WEAK_MS: i64 = 10_000;
/// A renamed version is the same audio under a reworded title: its length barely changes.
const RENAMED_MS: i64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// A strong match, found by the scanner.
    Auto,
    /// A suggestion you confirmed.
    Confirmed,
    /// Picked by hand.
    Manual,
}

impl How {
    fn as_str(self) -> &'static str {
        match self {
            How::Auto => "auto",
            How::Confirmed => "confirmed",
            How::Manual => "manual",
        }
    }

    fn parse(s: &str) -> How {
        match s {
            "confirmed" => How::Confirmed,
            "manual" => How::Manual,
            _ => How::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Replacement {
    /// The log entry.
    pub id: i64,
    /// The track, now playing from the new file.
    pub track_id: i64,
    /// The id the new file had as a track of its own (gone now; queues follow it).
    pub absorbed: i64,
    pub old_path: String,
    /// "MP3 128", "FLAC 16/44.1".
    pub old_format: String,
    pub new_path: String,
    pub new_format: String,
    pub how: How,
    /// Unix ms.
    pub at: i64,
    /// Playlists rewritten to the new file (paths).
    pub playlists: Vec<String>,
    pub undone: bool,
}

/// A track whose file went missing, and files that may be its new version (best first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub missing: i64,
    pub candidates: Vec<i64>,
    pub gone: Gone,
}

/// A track whose file went missing (missing tracks aren't in the app's lists, so what to
/// show about it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gone {
    pub track: i64,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// "MP3 128".
    pub format: String,
    pub duration_ms: i64,
    pub plays: i64,
    pub liked: bool,
    /// Playlist entries naming it.
    pub playlists: i64,
    /// Unix seconds.
    pub since: i64,
}

/// Missing tracks (all, newest first, or just `one`).
pub fn gone(c: &Connection, one: Option<i64>) -> rusqlite::Result<Vec<Gone>> {
    let mut q = c.prepare(
        "SELECT t.id, t.path, t.title, t.artist_display, COALESCE(a.title, ''), t.codec, t.lossless, t.sample_rate, t.bit_depth,
                t.bitrate, t.duration_ms, (SELECT COALESCE(SUM(counted), 0) FROM play_events WHERE track_id = t.id),
                EXISTS(SELECT 1 FROM likes WHERE track_id = t.id),
                (SELECT COUNT(*) FROM playlist_entries WHERE track_id = t.id), t.missing_since
         FROM tracks t LEFT JOIN albums a ON a.id = t.album_id
         WHERE t.missing_since IS NOT NULL AND (?1 IS NULL OR t.id = ?1) ORDER BY t.missing_since DESC, t.id",
    )?;
    q.query_map([one], |r| {
        Ok(Gone {
            track: r.get(0)?,
            path: r.get(1)?,
            title: r.get(2)?,
            artist: r.get(3)?,
            album: r.get(4)?,
            format: format_label(&r.get::<_, String>(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?),
            duration_ms: r.get(10)?,
            plays: r.get(11)?,
            liked: r.get(12)?,
            playlists: r.get(13)?,
            since: r.get(14)?,
        })
    })?
    .collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn khz(rate: i64) -> String {
    let k = rate as f64 / 1000.0;
    if k.fract() == 0.0 { format!("{k:.0}") } else { format!("{k:.1}") }
}

/// "FLAC 16/44.1", "MP3 128".
pub fn format_label(codec: &str, lossless: bool, rate: Option<i64>, bits: Option<i64>, bitrate: Option<i64>) -> String {
    let rate = rate.unwrap_or(44_100);
    match (lossless, bits) {
        (true, Some(b)) => format!("{codec} {b}/{}", khz(rate)),
        (true, None) => format!("{codec} {} kHz", khz(rate)),
        _ => format!("{codec} {}", bitrate.unwrap_or(0)),
    }
}

/// The title without what versions add: "Idioteque (2009 Remaster)" and "Idioteque - Remastered"
/// both give "idioteque".
pub fn base_title(t: &str) -> String {
    let mut s = norm(t);
    loop {
        let trimmed = s.trim_end();
        let cut = match trimmed.chars().last() {
            Some(')') => trimmed.rfind(" ("),
            Some(']') => trimmed.rfind(" ["),
            _ => None,
        };
        match cut {
            Some(i) if i > 0 => s = trimmed[..i].to_string(),
            _ => break,
        }
    }
    if let Some((head, tail)) = s.rsplit_once(" - ")
        && (tail.contains("remaster") || tail.contains("version") || tail.contains("mono") || tail.contains("stereo"))
        && !head.is_empty()
    {
        s = head.to_string();
    }
    s.trim().to_string()
}

/// What matching looks at.
struct Song {
    id: i64,
    artist: String,
    primary: Option<i64>,
    title: String,
    base: String,
    /// The base title's words, sorted, without duplicates.
    words: Vec<String>,
    album: Option<i64>,
    track_no: Option<i64>,
    disc_no: Option<i64>,
    dur: i64,
    mbid: Option<String>,
    audio: Option<String>,
    missing: bool,
}

fn songs(c: &Connection) -> rusqlite::Result<Vec<Song>> {
    let mut q = c.prepare(
        "SELECT t.id, t.artist_display, (SELECT artist_id FROM track_artists WHERE track_id = t.id AND position = 0),
                t.title, t.album_id, t.track_no, t.disc_no, t.duration_ms, t.mb_recording_id, t.audio_id, t.missing_since IS NOT NULL
         FROM tracks t",
    )?;
    q.query_map([], |r| {
        let title: String = r.get(3)?;
        Ok(Song {
            id: r.get(0)?,
            artist: norm(&r.get::<_, String>(1)?),
            primary: r.get(2)?,
            base: base_title(&title),
            words: title_words(&base_title(&title)),
            title: norm(&title),
            album: r.get(4)?,
            track_no: r.get(5)?,
            disc_no: r.get(6)?,
            dur: r.get(7)?,
            mbid: r.get::<_, Option<String>>(8)?.filter(|s| !s.is_empty()),
            audio: r.get(9)?,
            missing: r.get(10)?,
        })
    })?
    .collect()
}

/// Whether any track's file is missing: without one there is nothing to match, and reading
/// every song for it took 40 ms with 20,000 tracks.
fn any_missing(c: &Connection) -> rusqlite::Result<bool> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM tracks WHERE missing_since IS NOT NULL)", [], |r| r.get(0))
}

fn rejects(c: &Connection) -> rusqlite::Result<HashSet<(i64, String)>> {
    let mut q = c.prepare("SELECT track_id, audio_id FROM replacement_rejects")?;
    q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

fn same_artist(a: &Song, b: &Song) -> bool {
    a.artist == b.artist || (a.primary.is_some() && a.primary == b.primary)
}

fn same_mbid(a: &Song, b: &Song) -> bool {
    a.mbid.is_some() && a.mbid == b.mbid
}

fn strong(m: &Song, p: &Song) -> bool {
    if (m.dur - p.dur).abs() > STRONG_MS {
        return false;
    }
    same_mbid(m, p)
        || (same_artist(m, p)
            && m.title == p.title
            && m.album.is_some()
            && m.album == p.album
            && m.track_no.is_some()
            && m.track_no == p.track_no
            && (m.disc_no.is_none() || p.disc_no.is_none() || m.disc_no == p.disc_no))
}

fn weak(m: &Song, p: &Song) -> bool {
    (m.dur - p.dur).abs() <= WEAK_MS && (same_mbid(m, p) || (!m.base.is_empty() && m.base == p.base && same_artist(m, p)))
}

/// The same song under a reworded title (a file from another source, named its way).
fn renamed(m: &Song, p: &Song) -> bool {
    (m.dur - p.dur).abs() <= RENAMED_MS && same_artist(m, p) && similar_titles(&m.words, &p.words)
}

/// What Insights suggests.
fn suggested(m: &Song, p: &Song) -> bool {
    weak(m, p) || renamed(m, p)
}

/// A title's words: lowercase, apostrophes dropped ("We're" and "Were" are the same word, as
/// file names often write it), split at anything else that isn't a letter or a digit.
fn title_words(title: &str) -> Vec<String> {
    let t: String = norm(title).chars().filter(|c| !matches!(c, '\'' | '’' | 'ʼ')).collect();
    let mut w: Vec<String> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    w.sort_unstable();
    w.dedup();
    w
}

/// At least two words in common, and more than half of all the words of both: "Untitled 1"
/// and "Untitled 2", "Part I" and "Part II", or "Paula - En Vivo" and "Sombras - En Vivo"
/// are not alike.
fn similar_titles(a: &[String], b: &[String]) -> bool {
    let (mut i, mut j, mut shared) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                shared += 1;
                i += 1;
                j += 1;
            }
        }
    }
    shared >= 2 && shared * 2 > a.len() + b.len() - shared
}

/// For every missing track, the present tracks that `test` accepts (rejected files left out).
fn candidates<'a>(all: &'a [Song], rejected: &HashSet<(i64, String)>, test: fn(&Song, &Song) -> bool) -> HashMap<i64, Vec<&'a Song>> {
    let mut by_base: HashMap<&str, Vec<&Song>> = HashMap::new();
    let mut by_mbid: HashMap<&str, Vec<&Song>> = HashMap::new();
    // Renamed versions share only the artist.
    let mut by_artist: HashMap<&str, Vec<&Song>> = HashMap::new();
    let mut by_primary: HashMap<i64, Vec<&Song>> = HashMap::new();
    for p in all.iter().filter(|s| !s.missing) {
        by_base.entry(p.base.as_str()).or_default().push(p);
        if let Some(m) = p.mbid.as_deref() {
            by_mbid.entry(m).or_default().push(p);
        }
        by_artist.entry(p.artist.as_str()).or_default().push(p);
        if let Some(a) = p.primary {
            by_primary.entry(a).or_default().push(p);
        }
    }
    let mut out = HashMap::new();
    for m in all.iter().filter(|s| s.missing) {
        let mut seen = HashSet::new();
        let pool = by_base
            .get(m.base.as_str())
            .into_iter()
            .flatten()
            .chain(m.mbid.as_deref().and_then(|x| by_mbid.get(x)).into_iter().flatten())
            .chain(by_artist.get(m.artist.as_str()).into_iter().flatten())
            .chain(m.primary.and_then(|a| by_primary.get(&a)).into_iter().flatten());
        let found: Vec<&Song> = pool
            .filter(|p| seen.insert(p.id))
            .filter(|p| test(m, p))
            .filter(|p| p.audio.as_ref().is_none_or(|a| !rejected.contains(&(m.id, a.clone()))))
            .copied()
            .collect();
        if !found.is_empty() {
            out.insert(m.id, found);
        }
    }
    out
}

/// Strong matches to replace at once after a scan: (missing track, new file's track). Only
/// pairs where something just changed (the file just went missing, or the new one just
/// arrived), so older state is suggested rather than changed by surprise.
pub(crate) fn strong_pairs(c: &Connection, just_missing: &HashSet<i64>, just_added: &HashSet<i64>) -> rusqlite::Result<Vec<(i64, i64)>> {
    if !any_missing(c)? {
        return Ok(Vec::new());
    }
    let all = songs(c)?;
    let found = candidates(&all, &rejects(c)?, strong);
    let mut claims: HashMap<i64, usize> = HashMap::new();
    for ps in found.values() {
        for p in ps {
            *claims.entry(p.id).or_default() += 1;
        }
    }
    let mut pairs: Vec<(i64, i64)> = found
        .iter()
        .filter(|(_, ps)| ps.len() == 1)
        .map(|(&m, ps)| (m, ps[0].id))
        .filter(|(m, p)| claims.get(p) == Some(&1) && (just_missing.contains(m) || just_added.contains(p)))
        .collect();
    pairs.sort_unstable();
    Ok(pairs)
}

/// Does the track have anything worth carrying to a new file?
fn has_state(c: &Connection, id: i64) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM play_events WHERE track_id = ?1) OR EXISTS(SELECT 1 FROM likes WHERE track_id = ?1)
             OR EXISTS(SELECT 1 FROM playlist_entries WHERE track_id = ?1) OR EXISTS(SELECT 1 FROM lyrics_offsets WHERE track_id = ?1)
             OR EXISTS(SELECT 1 FROM mood_exclusions WHERE track_id = ?1)",
        [id],
        |r| r.get(0),
    )
}

fn replace_id(list: &str, from: i64, to: i64) -> Option<String> {
    let ids: Vec<i64> = list.split(',').filter_map(|t| t.trim().parse().ok()).collect();
    if !ids.contains(&from) {
        return None;
    }
    let mut seen = HashSet::new();
    let out: Vec<String> = ids.into_iter().map(|i| if i == from { to } else { i }).filter(|i| seen.insert(*i)).map(|i| i.to_string()).collect();
    Some(out.join(","))
}

/// A context naming track `from` ("radio:track:12", "similar:12", "radio:tracks:3,12")
/// names `to` instead; None when it doesn't name it.
fn move_context(ctx: &str, from: i64, to: i64) -> Option<String> {
    let p: Vec<&str> = ctx.split(':').collect();
    match p.as_slice() {
        ["radio", "track", id] if id.parse() == Ok(from) => Some(format!("radio:track:{to}")),
        ["similar", id] if id.parse() == Ok(from) => Some(format!("similar:{to}")),
        ["radio", "tracks", list] => replace_id(list, from, to).map(|l| format!("radio:tracks:{l}")),
        _ => None,
    }
}

/// Track `m` (its file gone) takes over the file of track `p`, which disappears into it.
pub(crate) fn take_over_tx(tx: &Transaction, m: i64, p: i64, how: How) -> anyhow::Result<Replacement> {
    type Old = (String, bool, Option<String>, String, bool, Option<i64>, Option<i64>, Option<i64>, i64, i64);
    let old: Old = tx
        .query_row(
            "SELECT path, missing_since IS NOT NULL, audio_id, codec, lossless, sample_rate, bit_depth, bitrate, size, duration_ms FROM tracks WHERE id = ?1",
            [m],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("that track isn't in the library"))?;
    type New = (String, bool, Option<String>, String, bool, Option<i64>, Option<i64>, Option<i64>);
    let new: New = tx
        .query_row(
            "SELECT path, missing_since IS NOT NULL, audio_id, codec, lossless, sample_rate, bit_depth, bitrate FROM tracks WHERE id = ?1",
            [p],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("the new file isn't in the library"))?;
    if m == p {
        anyhow::bail!("a file can't replace itself");
    }
    if !old.1 {
        anyhow::bail!("its file is still there");
    }
    if new.1 {
        anyhow::bail!("the new file is missing too");
    }

    // What the new file had of its own comes along.
    let moved_plays: Vec<i64> = {
        let mut q = tx.prepare("SELECT id FROM play_events WHERE track_id = ?1")?;
        q.query_map([p], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    tx.execute("UPDATE play_events SET track_id = ?1 WHERE track_id = ?2", [m, p])?;
    let p_liked: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM likes WHERE track_id = ?1)", [p], |r| r.get(0))?;
    let m_liked: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM likes WHERE track_id = ?1)", [m], |r| r.get(0))?;
    let moved_like = p_liked && !m_liked;
    if moved_like {
        tx.execute("UPDATE likes SET track_id = ?1 WHERE track_id = ?2", [m, p])?;
    } else {
        tx.execute("DELETE FROM likes WHERE track_id = ?1", [p])?;
    }
    for table in ["lyrics", "lyrics_offsets"] {
        tx.execute(&format!("UPDATE OR IGNORE {table} SET track_id = ?1 WHERE track_id = ?2"), [m, p])?;
        tx.execute(&format!("DELETE FROM {table} WHERE track_id = ?1"), [p])?;
    }
    tx.execute("INSERT OR IGNORE INTO mood_exclusions(track_id, mood) SELECT ?1, mood FROM mood_exclusions WHERE track_id = ?2", [m, p])?;
    tx.execute("DELETE FROM mood_exclusions WHERE track_id = ?1", [p])?;
    crate::changes::move_track(tx, p, m)?;
    // Playlist entries naming the old file no longer find it (the playlists are rewritten
    // afterwards when repair is on); entries naming the new file now mean this track.
    tx.execute("UPDATE playlist_entries SET track_id = NULL WHERE track_id = ?1", [m])?;
    tx.execute("UPDATE playlist_entries SET track_id = ?1 WHERE track_id = ?2", [m, p])?;
    // Contexts naming the new file's own id (a radio started from it): its id goes, and the
    // next new track may get it, so they name the track instead.
    let contexts: Vec<String> = {
        let mut q = tx.prepare(
            "SELECT DISTINCT context FROM play_events WHERE context LIKE 'radio:track%' OR context LIKE 'similar:%'
             UNION SELECT context FROM resume WHERE context LIKE 'radio:track%' OR context LIKE 'similar:%'",
        )?;
        q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    for ctx in contexts {
        if let Some(to) = move_context(&ctx, p, m) {
            tx.execute("UPDATE play_events SET context = ?1 WHERE context = ?2", params![to, ctx])?;
            tx.execute("UPDATE OR IGNORE resume SET context = ?1 WHERE context = ?2", params![to, ctx])?;
            tx.execute("DELETE FROM resume WHERE context = ?1", [&ctx])?;
        }
    }
    // Duplicates the user checked with the new file's track stay checked with this one.
    tx.execute(
        "INSERT OR IGNORE INTO duplicate_dismissals(a, b, at)
         SELECT min(?1, o), max(?1, o), at FROM (SELECT CASE WHEN a = ?2 THEN b ELSE a END AS o, at FROM duplicate_dismissals WHERE a = ?2 OR b = ?2)
         WHERE o != ?1",
        [m, p],
    )?;
    // Continue playing and generated playlists name tracks by id.
    tx.execute("UPDATE resume SET track_id = ?1 WHERE track_id = ?2", [m, p])?;
    let heard: Vec<(String, String)> = {
        let mut q = tx.prepare("SELECT context, heard FROM resume")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
    };
    for (ctx, h) in heard {
        if let Some(h) = replace_id(&h, p, m) {
            tx.execute("UPDATE resume SET heard = ?1 WHERE context = ?2", params![h, ctx])?;
        }
    }
    let mixes: Vec<(String, String, String)> = {
        let mut q = tx.prepare("SELECT id, period, tracks FROM mixes")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?
    };
    for (id, period, t) in mixes {
        if let Some(t) = replace_id(&t, p, m) {
            tx.execute("UPDATE mixes SET tracks = ?1 WHERE id = ?2 AND period = ?3", params![t, id, period])?;
        }
    }
    // The new file's credits and everything read from it move into the track; the old row of
    // the new file goes. (Its path is moved aside first: paths are unique.)
    tx.execute("DELETE FROM track_artists WHERE track_id = ?1", [m])?;
    tx.execute("UPDATE track_artists SET track_id = ?1 WHERE track_id = ?2", [m, p])?;
    tx.execute("UPDATE tracks SET path = '/' || path WHERE id = ?1", [p])?;
    tx.execute(
        "UPDATE tracks SET (path, path_nfc, size, mtime_ns, inode, audio_id, title, artist_display, album_id, genre_id,
                track_no, track_total, disc_no, disc_total, year, original_year, duration_ms, codec, lossless,
                sample_rate, bit_depth, channels, bitrate, composer, isrc, mb_recording_id, mb_release_group_id,
                rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, lyrics, art_hash, updated_at, missing_since) =
            (SELECT substr(path, 2), path_nfc, size, mtime_ns, inode, audio_id, title, artist_display, album_id, genre_id,
                track_no, track_total, disc_no, disc_total, year, original_year, duration_ms, codec, lossless,
                sample_rate, bit_depth, channels, bitrate, composer, isrc, mb_recording_id, mb_release_group_id,
                rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, lyrics, art_hash, ?3, NULL
             FROM tracks WHERE id = ?2)
         WHERE id = ?1",
        params![m, p, crate::sync::now()],
    )?;
    tx.execute("DELETE FROM tracks WHERE id = ?1", [p])?;

    let at = now_ms();
    let moved = moved_plays.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    tx.execute(
        "INSERT INTO replacements(track_id, old_path, old_audio_id, old_codec, old_lossless, old_sample_rate, old_bit_depth,
             old_bitrate, old_size, old_duration_ms, new_path, new_audio_id, absorbed_id, moved_plays, moved_like, playlists, how, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, '', ?16, ?17)",
        params![m, old.0, old.2, old.3, old.4, old.5, old.6, old.7, old.8, old.9, new.0, new.2, p, moved, moved_like, how.as_str(), at],
    )?;
    Ok(Replacement {
        id: tx.last_insert_rowid(),
        track_id: m,
        absorbed: p,
        old_path: old.0,
        old_format: format_label(&old.3, old.4, old.5, old.6, old.7),
        new_path: new.0,
        new_format: format_label(&new.3, new.4, new.5, new.6, new.7),
        how,
        at,
        playlists: Vec::new(),
        undone: false,
    })
}

pub(crate) fn save_playlists(tx: &Connection, id: i64, playlists: &[String]) -> rusqlite::Result<()> {
    tx.execute("UPDATE replacements SET playlists = ?1 WHERE id = ?2", params![playlists.join("\n"), id])?;
    Ok(())
}

impl Library {
    /// Track `missing` (its file gone) plays from the file of track `new` from now on, with its
    /// history; playlists naming the old file are rewritten (when repair is on).
    pub fn take_over(&self, missing: i64, new: i64, how: How) -> anyhow::Result<Replacement> {
        let mut r = {
            let mut conn = self.writer();
            let tx = conn.transaction()?;
            let r = take_over_tx(&tx, missing, new, how)?;
            crate::sync::cleanup_orphans(&tx)?;
            tx.commit()?;
            r
        };
        let mut paths = Vec::new();
        if self.options().auto_repair_playlists {
            let fixed = self.repair_playlists(&[(r.track_id, r.old_path.clone(), r.new_path.clone())], &mut paths)?;
            r.playlists = fixed.into_iter().map(|(rel, _, _)| rel).collect();
            save_playlists(&self.writer(), r.id, &r.playlists)?;
        }
        self.sync_playlists(&paths, false, &mut crate::Report::default())?;
        Ok(r)
    }

    /// "Not the same song": don't match this file with that track again.
    pub fn reject_replacement(&self, missing: i64, candidate: i64) -> anyhow::Result<()> {
        let conn = self.writer();
        let audio: Option<String> = conn.query_row("SELECT audio_id FROM tracks WHERE id = ?1", [candidate], |r| r.get(0)).optional()?.flatten();
        if let Some(a) = audio {
            conn.execute("INSERT OR IGNORE INTO replacement_rejects(track_id, audio_id) VALUES (?1, ?2)", params![missing, a])?;
        }
        Ok(())
    }

    /// Tracks whose file went missing (with something worth keeping) and the files that may
    /// be their new version, best first. Strong matches that weren't done (older than the
    /// scan, or with rivals) are here too.
    pub fn replacement_suggestions(c: &Connection) -> anyhow::Result<Vec<Suggestion>> {
        if !any_missing(c)? {
            return Ok(Vec::new());
        }
        let all = songs(c)?;
        let by_id: HashMap<i64, &Song> = all.iter().map(|s| (s.id, s)).collect();
        let found = candidates(&all, &rejects(c)?, suggested);
        let mut out = Vec::new();
        for (m, ps) in found {
            if !has_state(c, m)? {
                continue;
            }
            let ms = by_id[&m];
            let mut ps: Vec<&Song> = ps;
            // Sure matches first, then the same title, then renamed versions.
            ps.sort_by_key(|p| (!strong(ms, p), !weak(ms, p), p.album != ms.album, (p.dur - ms.dur).abs(), p.id));
            let Some(g) = gone(c, Some(m))?.pop() else { continue };
            out.push(Suggestion { missing: m, candidates: ps.iter().map(|p| p.id).collect(), gone: g });
        }
        out.sort_by_key(|s| s.missing);
        Ok(out)
    }

    /// Replacements not undone, newest first.
    pub fn recent_replacements(c: &Connection, limit: usize) -> anyhow::Result<Vec<Replacement>> {
        let mut q = c.prepare(
            "SELECT r.id, r.track_id, r.old_path, r.old_codec, r.old_lossless, r.old_sample_rate, r.old_bit_depth, r.old_bitrate,
                    r.new_path, t.codec, t.lossless, t.sample_rate, t.bit_depth, t.bitrate, r.how, r.at, r.playlists,
                    COALESCE(r.absorbed_id, 0)
             FROM replacements r JOIN tracks t ON t.id = r.track_id
             WHERE r.undone_at IS NULL ORDER BY r.at DESC, r.id DESC LIMIT ?1",
        )?;
        let rows = q.query_map([limit as i64], |r| {
            Ok(Replacement {
                id: r.get(0)?,
                track_id: r.get(1)?,
                absorbed: r.get(17)?,
                old_path: r.get(2)?,
                old_format: format_label(&r.get::<_, String>(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?),
                new_path: r.get(8)?,
                new_format: format_label(&r.get::<_, String>(9)?, r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?),
                how: How::parse(&r.get::<_, String>(14)?),
                at: r.get(15)?,
                playlists: r.get::<_, String>(16)?.lines().filter(|l| !l.is_empty()).map(str::to_string).collect(),
                undone: false,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Undo a replacement: the track goes back to its old (missing) file, and the new file
    /// becomes a track of its own again with what it brought and what happened since (plays
    /// after the replacement, its like). Playlists rewritten to the new file name the old one
    /// again. Returns the new file's track id.
    pub fn undo_replacement(&self, id: i64) -> anyhow::Result<i64> {
        type Row = (i64, String, Option<String>, String, bool, Option<i64>, Option<i64>, Option<i64>, i64, i64, Option<String>, String, bool, String, i64, Option<i64>);
        let (track, old_path, old_audio, codec, lossless, rate, bits, bitrate, size, dur, new_audio, moved, moved_like, playlists, at, undone): Row = {
            let conn = self.writer();
            conn.query_row(
                "SELECT track_id, old_path, old_audio_id, old_codec, old_lossless, old_sample_rate, old_bit_depth, old_bitrate,
                        old_size, old_duration_ms, new_audio_id, moved_plays, moved_like, playlists, at, undone_at
                 FROM replacements WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?,
                        r.get(12)?, r.get(13)?, r.get(14)?, r.get(15)?,
                    ))
                },
            )?
        };
        if undone.is_some() {
            anyhow::bail!("already undone");
        }
        // 1. The track goes back to the old file (missing; restored if it ever comes back).
        let new_rel: String = {
            let mut conn = self.writer();
            let tx = conn.transaction()?;
            let cur: String = tx.query_row("SELECT path FROM tracks WHERE id = ?1", [track], |r| r.get(0)).optional()?.ok_or_else(|| anyhow::anyhow!("the track is gone"))?;
            let taken: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tracks WHERE path = ?1 AND id != ?2)", params![old_path, track], |r| r.get(0))?;
            if taken {
                anyhow::bail!("the old file is back in your library as a track of its own");
            }
            tx.execute(
                "UPDATE tracks SET path = ?1, path_nfc = ?2, audio_id = ?3, codec = ?4, lossless = ?5, sample_rate = ?6, bit_depth = ?7,
                        bitrate = ?8, size = ?9, duration_ms = ?10, mtime_ns = 0, inode = 0, missing_since = ?11 WHERE id = ?12",
                params![old_path, nfc(&old_path), old_audio, codec, lossless, rate, bits, bitrate, size, dur, crate::sync::now(), track],
            )?;
            if let Some(a) = &new_audio {
                tx.execute("INSERT OR IGNORE INTO replacement_rejects(track_id, audio_id) VALUES (?1, ?2)", params![track, a])?;
            }
            tx.execute("UPDATE replacements SET undone_at = ?1 WHERE id = ?2", params![now_ms(), id])?;
            tx.commit()?;
            cur
        };
        // 2. The new file becomes a track of its own again.
        self.apply(&[self.abs(&new_rel)], true)?;
        let n: i64 = {
            let conn = self.writer();
            conn.query_row("SELECT id FROM tracks WHERE path = ?1", [&new_rel], |r| r.get(0)).optional()?.ok_or_else(|| anyhow::anyhow!("the new file can't be read"))?
        };
        // 3. What it brought and what happened since go with it.
        {
            let mut conn = self.writer();
            let tx = conn.transaction()?;
            let moved: HashSet<i64> = moved.split(',').filter_map(|t| t.parse().ok()).collect();
            let events: Vec<(i64, i64)> = {
                let mut q = tx.prepare("SELECT id, started_at FROM play_events WHERE track_id = ?1")?;
                q.query_map([track], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
            };
            for (e, started) in events {
                if started >= at || moved.contains(&e) {
                    tx.execute("UPDATE play_events SET track_id = ?1 WHERE id = ?2", [n, e])?;
                }
            }
            let liked_at: Option<i64> = tx.query_row("SELECT liked_at FROM likes WHERE track_id = ?1", [track], |r| r.get(0)).optional()?;
            if liked_at.is_some_and(|l| moved_like || l >= at) {
                tx.execute("UPDATE OR IGNORE likes SET track_id = ?1 WHERE track_id = ?2", [n, track])?;
                for t in [n, track] {
                    crate::changes::note(&tx, crate::changes::What::Like, t, "", now_ms())?;
                }
            }
            tx.commit()?;
        }
        // 4. Playlists name the old file again.
        let mut paths: Vec<(String, PathBuf, Option<crate::sync::Stat>)> = Vec::new();
        let files = self.playlist_files();
        for rel in playlists.lines().filter(|l| !l.is_empty()) {
            let abs = self.abs(rel);
            let Ok(bytes) = std::fs::read(&abs) else { continue };
            let mut pl = Playlist::parse(&bytes);
            let dir = abs.parent().unwrap_or(&self.root).to_path_buf();
            let mut changed = false;
            for e in &mut pl.entries {
                if resolve_location(&e.location, &dir).and_then(|p| self.rel(&p)).is_some_and(|r| nfc(&r) == nfc(&new_rel)) {
                    e.location = location_for(&self.abs(&old_path), &dir);
                    changed = true;
                }
            }
            if changed {
                // The rest is undone already: one playlist that can't be written is no reason
                // to say that it isn't.
                if let Err(e) = vinile_playlists::write_atomic(&abs, &pl.to_bytes()) {
                    tracing::warn!("{rel}: could not be rewritten: {e}");
                    continue;
                }
                paths.push((rel.to_string(), abs.clone(), stat(&abs)));
            }
        }
        drop(files);
        self.sync_playlists(&paths, false, &mut crate::Report::default())?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_without_version_notes() {
        assert_eq!(base_title("Idioteque"), "idioteque");
        assert_eq!(base_title("Idioteque (2009 Remaster)"), "idioteque");
        assert_eq!(base_title("Idioteque [Bonus] (Live)"), "idioteque");
        assert_eq!(base_title("Idioteque - Remastered 2011"), "idioteque");
        assert_eq!(base_title("Love - Hate"), "love - hate");
        assert_eq!(base_title("(Untitled)"), "(untitled)");
    }

    fn song(id: i64, artist: &str, title: &str, dur: i64) -> Song {
        Song {
            id,
            artist: norm(artist),
            primary: None,
            title: norm(title),
            base: base_title(title),
            words: title_words(&base_title(title)),
            album: None,
            track_no: None,
            disc_no: None,
            dur,
            mbid: None,
            audio: None,
            missing: false,
        }
    }

    #[test]
    fn renamed_versions_are_suggested() {
        let ghost = "In Love With a Ghost";
        // Two files replaced by versions from another source, with their titles reworded.
        let old = song(1, ghost, "We've Never Met but Can We Have a Cup of Coffee or Something", 199_632);
        let new = song(2, "In Love With A Ghost", "we've never met but, can we have a coffee or something", 199_668);
        assert!(renamed(&old, &new) && suggested(&old, &new) && !weak(&old, &new) && !strong(&old, &new));
        let old = song(3, ghost, "I Was Feeling Down, I Found a Nice Witch and We're Friends", 230_272);
        let new = song(4, ghost, "i was feeling down then i found a nice witch and now were best friends", 230_226);
        assert!(renamed(&old, &new));
        // Not: another artist, a length that differs by more than a second, too few words alike.
        assert!(!renamed(&old, &song(5, "Someone Else", "i was feeling down then i found a nice witch and now were best friends", 230_226)));
        assert!(!renamed(&old, &song(6, ghost, "i was feeling down then i found a nice witch and now were best friends", 231_400)));
        // (Live versions of two songs of one concert, as long as each other, were alike before
        // version notes were left out.)
        for (a, b) in [
            ("Untitled 1", "Untitled 2"),
            ("Part I", "Part II"),
            ("Intro", "Outro"),
            ("Love Song", "Song for Love Lost Long Ago"),
            ("Paula (En Vivo)", "Sombras (En Vivo)"),
            ("Paula - En Vivo", "Sombras - En Vivo"),
        ] {
            assert!(!renamed(&song(7, ghost, a, 60_000), &song(8, ghost, b, 60_000)), "{a} / {b}");
        }
        assert_eq!(title_words("We're friends, we’re FRIENDS!"), ["friends", "were"]);
    }

    #[test]
    fn ids_in_lists_are_replaced_once() {
        assert_eq!(replace_id("1,2,3", 2, 9).as_deref(), Some("1,9,3"));
        assert_eq!(replace_id("1,2,9", 2, 9).as_deref(), Some("1,9"));
        assert_eq!(replace_id("1,3", 2, 9), None);
    }

    #[test]
    fn contexts_follow_the_track() {
        assert_eq!(move_context("radio:track:9", 9, 2).as_deref(), Some("radio:track:2"));
        assert_eq!(move_context("similar:9", 9, 2).as_deref(), Some("similar:2"));
        assert_eq!(move_context("radio:tracks:1,9,3", 9, 2).as_deref(), Some("radio:tracks:1,2,3"));
        assert_eq!(move_context("radio:track:19", 9, 2), None);
        assert_eq!(move_context("album:9", 9, 2), None);
    }

    #[test]
    fn labels() {
        assert_eq!(format_label("FLAC", true, Some(44_100), Some(16), Some(900)), "FLAC 16/44.1");
        assert_eq!(format_label("MP3", false, Some(44_100), None, Some(128)), "MP3 128");
    }
}
