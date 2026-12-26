//! Backup and restore: one zip with everything that isn't in the music files.
//!
//! ```text
//! manifest.json      format, app version, date, counts, what's included
//! user_state.json    plays and skips, likes, lyrics offsets, "not this mood", where each
//!                    context was left (Continue playing), generated playlists, custom playlist
//!                    covers and artist pictures (by file name under images/)
//! tracks.json        identity of every track the state mentions: audio id, MusicBrainz id,
//!                    path, artist / title / album / duration, and its album, artist and genre
//! ids.json           album, artist, genre and playlist ids with what identifies them anywhere
//!                    (album key, normalised name, playlist path), to move contexts across
//! settings.json      the app's settings (no secrets: those stay in the keyring)
//! images/            custom playlist covers and artist pictures
//! playlists/         copies of the .m3u8 files (optional)
//! analysis.sqlite    analysis results by audio id (optional; skips hours of re-analysis)
//! ```
//!
//! Restoring matches tracks by audio id, then MusicBrainz id, then path, then artist + title +
//! duration within 2 s; a preview shows what matched before anything is written. Merging keeps
//! what is already there (plays are told apart by track and start time); replacing clears the
//! user state first. Nothing in the music folder is touched except missing playlists, which
//! are written back only when asked.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::Library;
use crate::model::norm;

pub const FORMAT: u32 = 1;
/// Largest entry read from a backup into memory, and all of them together (a damaged or
/// hostile zip can't fill the memory). The analysis is copied to a file, with its own limit.
const MAX_ENTRY: u64 = 1 << 30;
const MAX_IN_MEMORY: u64 = 2 << 30;
const MAX_ANALYSIS: u64 = 16 << 30;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counts {
    pub tracks: usize,
    /// Every playback kept, skips and short listens included.
    pub plays: usize,
    /// The ones that count as plays (as Insights, the Plays column and Last.fm count them).
    /// Older backups don't say (0): see `Backup::counted_plays`.
    #[serde(default)]
    pub counted_plays: usize,
    pub likes: usize,
    pub lyrics_offsets: usize,
    pub mood_exclusions: usize,
    pub resume: usize,
    pub mixes: usize,
    pub playlist_covers: usize,
    pub artist_pictures: usize,
    pub playlists: usize,
    pub analysis: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Included {
    pub analysis: bool,
    pub playlists: bool,
    pub settings: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub app_version: String,
    /// Unix ms.
    pub created: i64,
    pub counts: Counts,
    pub included: Included,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackOut {
    pub id: i64,
    pub audio_id: Option<String>,
    pub mbid: Option<String>,
    pub path: String,
    pub artist: String,
    pub title: String,
    pub album: String,
    pub duration_ms: i64,
    pub album_id: Option<i64>,
    pub artist_id: Option<i64>,
    pub genre_id: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Ids {
    /// (id, album key)
    albums: Vec<(i64, String)>,
    /// (id, normalised name)
    artists: Vec<(i64, String)>,
    genres: Vec<(i64, String)>,
    /// (id, path relative to the music folder)
    playlists: Vec<(i64, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Play {
    t: i64,
    at: i64,
    ms: i64,
    dur: Option<i64>,
    ctx: Option<String>,
    end: String,
    counted: bool,
    skipped: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Resume {
    context: String,
    track: i64,
    position_ms: i64,
    finished: bool,
    shuffled: bool,
    heard: Vec<i64>,
    updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Mix {
    id: String,
    period: String,
    analysed: bool,
    title: Option<String>,
    subtitle: Option<String>,
    tracks: Vec<i64>,
    built_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArtistPicture {
    /// Normalised artist name.
    artist: String,
    name: String,
    /// Under images/.
    file: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct UserState {
    plays: Vec<Play>,
    /// (track, liked at ms)
    likes: Vec<(i64, i64)>,
    lyrics_offsets: Vec<(i64, i64)>,
    mood_exclusions: Vec<(i64, String)>,
    resume: Vec<Resume>,
    mixes: Vec<Mix>,
    /// (playlist path, file under images/playlist-covers/)
    playlist_covers: Vec<(String, String)>,
    artist_pictures: Vec<ArtistPicture>,
    /// Probable duplicates checked: (track, track, at ms). (Older backups have none.)
    #[serde(default)]
    duplicate_dismissals: Vec<(i64, i64, i64)>,
}

#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    pub analysis: bool,
    pub playlists: bool,
    /// The app's settings as JSON (without secrets).
    pub settings: Option<Vec<u8>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn ids_of(s: &str) -> Vec<i64> {
    s.split(',').filter_map(|t| t.trim().parse().ok()).collect()
}

fn ids_text(ids: &[i64]) -> String {
    ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
}

/// Track ids inside a context string ("radio:track:12", "similar:12", "radio:tracks:1,2").
fn context_tracks(ctx: &str) -> Vec<i64> {
    let p: Vec<&str> = ctx.split(':').collect();
    match p.as_slice() {
        ["radio", "track", id] | ["similar", id] => ids_of(id),
        ["radio", "tracks", list] => ids_of(list),
        _ => Vec::new(),
    }
}

/// A playlist path from a backup is used only if it is a plain relative path to a playlist.
fn safe_playlist_path(rel: &str) -> bool {
    let p = Path::new(rel);
    let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
    !rel.is_empty()
        && matches!(ext.as_deref(), Some("m3u8" | "m3u"))
        && p.components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// A file name from a backup (covers, pictures): no folders, nothing hidden.
fn safe_file_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\']) && Path::new(name).components().count() == 1
}

impl Library {
    /// Write a backup to `out` (atomically: a `.part` file renamed when complete).
    pub fn export_backup(&self, out: &Path, o: &ExportOptions) -> anyhow::Result<Manifest> {
        let c = self.reader()?;
        let mut state = UserState::default();
        let mut q = c.prepare(
            "SELECT track_id, started_at, ms_played, duration_ms, context, end_reason, counted, skipped FROM play_events ORDER BY started_at",
        )?;
        state.plays = q
            .query_map([], |r| {
                Ok(Play { t: r.get(0)?, at: r.get(1)?, ms: r.get(2)?, dur: r.get(3)?, ctx: r.get(4)?, end: r.get(5)?, counted: r.get(6)?, skipped: r.get(7)? })
            })?
            .collect::<Result<_, _>>()?;
        let pairs = |sql: &str| -> anyhow::Result<Vec<(i64, i64)>> {
            let mut q = c.prepare(sql)?;
            Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?)
        };
        state.likes = pairs("SELECT track_id, liked_at FROM likes ORDER BY liked_at")?;
        state.lyrics_offsets = pairs("SELECT track_id, offset_ms FROM lyrics_offsets")?;
        let mut q = c.prepare("SELECT track_id, mood FROM mood_exclusions")?;
        state.mood_exclusions = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let mut q = c.prepare("SELECT a, b, at FROM duplicate_dismissals")?;
        state.duplicate_dismissals = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
        let mut q = c.prepare("SELECT context, track_id, position_ms, finished, shuffled, heard, updated_at FROM resume")?;
        state.resume = q
            .query_map([], |r| {
                Ok(Resume {
                    context: r.get(0)?,
                    track: r.get(1)?,
                    position_ms: r.get(2)?,
                    finished: r.get(3)?,
                    shuffled: r.get(4)?,
                    heard: ids_of(&r.get::<_, String>(5)?),
                    updated_at: r.get(6)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let mut q = c.prepare("SELECT id, period, analysed, title, subtitle, tracks, built_at FROM mixes")?;
        state.mixes = q
            .query_map([], |r| {
                Ok(Mix {
                    id: r.get(0)?,
                    period: r.get(1)?,
                    analysed: r.get(2)?,
                    title: r.get(3)?,
                    subtitle: r.get(4)?,
                    tracks: ids_of(&r.get::<_, String>(5)?),
                    built_at: r.get(6)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        state.playlist_covers = Library::playlist_covers(&c)?.into_iter().collect();
        state.playlist_covers.sort();

        // Images: playlist covers as they are, artist pictures from the art cache (the
        // largest rendering; the original file isn't kept).
        let mut images: Vec<(String, Vec<u8>)> = Vec::new();
        let covers_dir = self.paths.data.join("playlist-covers");
        state.playlist_covers.retain(|(_, file)| {
            // The name first: only files of that folder are read.
            let Some(bytes) = safe_file_name(file).then(|| std::fs::read(covers_dir.join(file)).ok()).flatten() else { return false };
            images.push((format!("images/playlist-covers/{file}"), bytes));
            true
        });
        let mut q = c.prepare(
            "SELECT a.norm, a.name, i.hash FROM artist_images i JOIN artists a ON a.id = i.artist_id
             WHERE i.source = 'user' AND i.hash IS NOT NULL ORDER BY a.norm",
        )?;
        let pics: Vec<(String, String, String)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
        for (n, (artist, name, hash)) in pics.into_iter().enumerate() {
            let largest = crate::artwork::SIZES.iter().rev().map(|s| self.art.path(&hash, &s.to_string())).find(|p| p.is_file());
            if let Some(bytes) = largest.and_then(|p| std::fs::read(p).ok()) {
                let file = format!("artist-{n}.jpg");
                images.push((format!("images/artists/{file}"), bytes));
                state.artist_pictures.push(ArtistPicture { artist, name, file });
            }
        }

        // Every track the state mentions.
        let mut wanted: HashSet<i64> = HashSet::new();
        wanted.extend(state.plays.iter().map(|p| p.t));
        wanted.extend(state.plays.iter().filter_map(|p| p.ctx.as_deref()).flat_map(context_tracks));
        wanted.extend(state.likes.iter().map(|x| x.0));
        wanted.extend(state.lyrics_offsets.iter().map(|x| x.0));
        wanted.extend(state.mood_exclusions.iter().map(|x| x.0));
        wanted.extend(state.duplicate_dismissals.iter().flat_map(|x| [x.0, x.1]));
        for r in &state.resume {
            wanted.insert(r.track);
            wanted.extend(r.heard.iter().copied());
            wanted.extend(context_tracks(&r.context));
        }
        for m in &state.mixes {
            wanted.extend(m.tracks.iter().copied());
        }
        let mut q = c.prepare(
            "SELECT t.id, t.audio_id, t.mb_recording_id, t.path, t.artist_display, t.title, COALESCE(a.title, ''),
                    t.duration_ms, t.album_id, (SELECT artist_id FROM track_artists WHERE track_id = t.id AND position = 0), t.genre_id
             FROM tracks t LEFT JOIN albums a ON a.id = t.album_id",
        )?;
        let mut tracks: Vec<TrackOut> = q
            .query_map([], |r| {
                Ok(TrackOut {
                    id: r.get(0)?,
                    audio_id: r.get(1)?,
                    mbid: r.get(2)?,
                    path: r.get(3)?,
                    artist: r.get(4)?,
                    title: r.get(5)?,
                    album: r.get(6)?,
                    duration_ms: r.get(7)?,
                    album_id: r.get(8)?,
                    artist_id: r.get(9)?,
                    genre_id: r.get(10)?,
                })
            })?
            .filter(|t| t.as_ref().map_or(true, |t| wanted.contains(&t.id)))
            .collect::<Result<_, _>>()?;
        tracks.sort_by_key(|t| t.id);

        let pairs_s = |sql: &str| -> anyhow::Result<Vec<(i64, String)>> {
            let mut q = c.prepare(sql)?;
            Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?)
        };
        let ids = Ids {
            albums: pairs_s("SELECT id, key FROM albums")?,
            artists: pairs_s("SELECT id, norm FROM artists")?,
            genres: pairs_s("SELECT id, norm FROM genres")?,
            playlists: pairs_s("SELECT id, path FROM playlists")?,
        };

        let mut playlists: Vec<(String, Vec<u8>)> = Vec::new();
        if o.playlists {
            for (_, rel) in &ids.playlists {
                if safe_playlist_path(rel)
                    && let Ok(bytes) = std::fs::read(self.root.join(rel))
                {
                    playlists.push((rel.clone(), bytes));
                }
            }
        }

        // Analysis into a small database of its own.
        let tmp = TempDir::new_in(&self.paths.cache)?;
        let mut analysis_rows = 0;
        let analysis_file = tmp.0.join("analysis.sqlite");
        if o.analysis {
            let a = Connection::open(&analysis_file)?;
            let path = self.paths.db().to_string_lossy().replace('%', "%25").replace('?', "%3f").replace('#', "%23");
            let src = format!("file:{path}?mode=ro");
            a.execute("ATTACH DATABASE ?1 AS src", [&src])?;
            a.execute_batch(
                "CREATE TABLE analysis AS SELECT * FROM src.analysis;
                 CREATE TABLE maest AS SELECT * FROM src.maest;
                 DETACH DATABASE src;",
            )?;
            analysis_rows = a.query_row("SELECT COUNT(*) FROM analysis", [], |r| r.get::<_, i64>(0))? as usize;
            drop(a);
        }

        let manifest = Manifest {
            format: FORMAT,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            created: now_ms(),
            counts: Counts {
                tracks: tracks.len(),
                plays: state.plays.len(),
                counted_plays: state.plays.iter().filter(|p| p.counted).count(),
                likes: state.likes.len(),
                lyrics_offsets: state.lyrics_offsets.len(),
                mood_exclusions: state.mood_exclusions.len(),
                resume: state.resume.len(),
                mixes: state.mixes.len(),
                playlist_covers: state.playlist_covers.len(),
                artist_pictures: state.artist_pictures.len(),
                playlists: playlists.len(),
                analysis: analysis_rows,
            },
            included: Included { analysis: o.analysis, playlists: o.playlists, settings: o.settings.is_some() },
        };

        let part = out.with_extension("zip.part");
        let result = (|| -> anyhow::Result<()> {
            let f = std::fs::File::create(&part)?;
            let mut z = zip::ZipWriter::new(std::io::BufWriter::new(f));
            let opts = zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            let mut put = |name: &str, bytes: &[u8]| -> anyhow::Result<()> {
                z.start_file(name, opts)?;
                z.write_all(bytes)?;
                Ok(())
            };
            put("manifest.json", &serde_json::to_vec_pretty(&manifest)?)?;
            put("user_state.json", &serde_json::to_vec(&state)?)?;
            put("tracks.json", &serde_json::to_vec(&tracks)?)?;
            put("ids.json", &serde_json::to_vec(&ids)?)?;
            if let Some(s) = &o.settings {
                put("settings.json", s)?;
            }
            for (name, bytes) in &images {
                put(name, bytes)?;
            }
            for (rel, bytes) in &playlists {
                put(&format!("playlists/{rel}"), bytes)?;
            }
            if o.analysis {
                // Streamed: for a large library it is hundreds of megabytes.
                let mut a = std::fs::File::open(&analysis_file)?;
                z.start_file("analysis.sqlite", opts.large_file(a.metadata()?.len() >= u32::MAX as u64))?;
                std::io::copy(&mut a, &mut z)?;
            }
            let mut inner = z.finish()?;
            inner.flush()?;
            inner.get_ref().sync_all()?;
            std::fs::rename(&part, out)?;
            Ok(())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        Ok(manifest)
    }
}

/// A folder for temporary files, removed with all it holds when dropped (however the work
/// ends: the analysis in it can be hundreds of megabytes).
struct TempDir(PathBuf);

impl TempDir {
    fn new_in(dir: &Path) -> anyhow::Result<TempDir> {
        let d = dir.join(format!(".vinile-tmp-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&d)?;
        Ok(TempDir(d))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A backup read into memory (all but the analysis, read again when restoring).
pub struct Backup {
    pub path: PathBuf,
    pub manifest: Manifest,
    pub tracks: Vec<TrackOut>,
    ids: Ids,
    state: UserState,
    pub settings: Option<Vec<u8>>,
    /// (path relative to the music folder, bytes)
    pub playlists: Vec<(String, Vec<u8>)>,
}

fn read_entry(z: &mut zip::ZipArchive<std::fs::File>, name: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    Ok(copy_entry(z, name, &mut buf, MAX_ENTRY)?.map(|_| buf))
}

/// Copy entry `name` into `out`, failing (rather than stopping short) past `max` bytes.
fn copy_entry(z: &mut zip::ZipArchive<std::fs::File>, name: &str, out: &mut impl Write, max: u64) -> anyhow::Result<Option<u64>> {
    let f = match z.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let too_big = || anyhow::anyhow!("{name} in the backup is larger than Vinile accepts");
    if f.size() > max {
        return Err(too_big());
    }
    let n = std::io::copy(&mut f.take(max + 1), out)?;
    if n > max {
        return Err(too_big());
    }
    Ok(Some(n))
}

impl Backup {
    /// Its plays that count (skips and short listens left out), whatever version made it.
    pub fn counted_plays(&self) -> usize {
        self.state.plays.iter().filter(|p| p.counted).count()
    }
}

pub fn read_backup(path: &Path) -> anyhow::Result<Backup> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let manifest: Manifest = serde_json::from_slice(&read_entry(&mut z, "manifest.json")?.ok_or_else(|| anyhow::anyhow!("not a Vinile backup (no manifest.json)"))?)?;
    if manifest.format > FORMAT {
        anyhow::bail!("this backup was made by a newer Vinile (format {}); update Vinile to restore it", manifest.format);
    }
    let json = |z: &mut zip::ZipArchive<std::fs::File>, name: &str| -> anyhow::Result<Vec<u8>> {
        read_entry(z, name)?.ok_or_else(|| anyhow::anyhow!("the backup is incomplete ({name} is missing)"))
    };
    let state: UserState = serde_json::from_slice(&json(&mut z, "user_state.json")?)?;
    let tracks: Vec<TrackOut> = serde_json::from_slice(&json(&mut z, "tracks.json")?)?;
    let ids: Ids = serde_json::from_slice(&json(&mut z, "ids.json")?)?;
    let settings = read_entry(&mut z, "settings.json")?;
    let names: Vec<String> = z.file_names().map(str::to_string).collect();
    let mut playlists = Vec::new();
    let mut total = [&settings].into_iter().flatten().map(|b| b.len() as u64).sum::<u64>();
    for n in names {
        if let Some(rel) = n.strip_prefix("playlists/")
            && safe_playlist_path(rel)
            && let Some(b) = read_entry(&mut z, &n)?
        {
            total += b.len() as u64;
            if total > MAX_IN_MEMORY {
                anyhow::bail!("the backup's playlists are larger than Vinile accepts");
            }
            playlists.push((rel.to_string(), b));
        }
    }
    playlists.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(Backup { path: path.to_path_buf(), manifest, tracks, ids, state, settings, playlists })
}

/// What a restore would do, before anything is written.
#[derive(Debug, Clone)]
pub struct Preview {
    /// Backup track id → track id here.
    map: HashMap<i64, i64>,
    pub matched: usize,
    /// Tracks of the backup with no match here, with their plays and whether liked.
    pub unmatched: Vec<(TrackOut, usize, bool)>,
    pub unmatched_plays: usize,
    pub unmatched_likes: usize,
    /// Playlists in the backup that are missing from the music folder (could be written back).
    pub missing_playlists: Vec<String>,
}

impl Backup {
    pub fn has_analysis(&self) -> bool {
        self.manifest.included.analysis
    }

    /// Match the backup's tracks with this library's.
    pub fn preview(&self, lib: &Library) -> anyhow::Result<Preview> {
        let c = lib.reader()?;
        struct Here {
            id: i64,
            audio: Option<String>,
            mbid: Option<String>,
            path: String,
            name: (String, String),
            dur: i64,
            present: bool,
        }
        let mut q = c.prepare("SELECT id, audio_id, mb_recording_id, path, artist_display, title, duration_ms, missing_since IS NULL FROM tracks")?;
        let here: Vec<Here> = q
            .query_map([], |r| {
                Ok(Here {
                    id: r.get(0)?,
                    audio: r.get(1)?,
                    mbid: r.get::<_, Option<String>>(2)?.filter(|s| !s.is_empty()),
                    path: r.get(3)?,
                    name: (norm(&r.get::<_, String>(4)?), norm(&r.get::<_, String>(5)?)),
                    dur: r.get(6)?,
                    present: r.get(7)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        // Present files first, so a vanished copy is the last resort.
        let mut order: Vec<&Here> = here.iter().collect();
        order.sort_by_key(|h| !h.present);
        let mut by_audio: HashMap<&str, i64> = HashMap::new();
        let mut by_mbid: HashMap<&str, i64> = HashMap::new();
        let mut by_path: HashMap<&str, i64> = HashMap::new();
        let mut by_name: HashMap<(&str, &str), Vec<(i64, i64)>> = HashMap::new();
        for h in &order {
            if let Some(a) = h.audio.as_deref() {
                by_audio.entry(a).or_insert(h.id);
            }
            if let Some(m) = h.mbid.as_deref() {
                by_mbid.entry(m).or_insert(h.id);
            }
            by_path.entry(h.path.as_str()).or_insert(h.id);
            by_name.entry((h.name.0.as_str(), h.name.1.as_str())).or_default().push((h.id, h.dur));
        }
        // Files replaced by a new version since the backup: their old audio and path still
        // lead to the track.
        let mut replaced_audio: HashMap<String, i64> = HashMap::new();
        let mut replaced_path: HashMap<String, i64> = HashMap::new();
        {
            let mut q = c.prepare(
                "SELECT old_audio_id, old_path, track_id FROM replacements WHERE undone_at IS NULL AND track_id IN (SELECT id FROM tracks) ORDER BY at",
            )?;
            for row in q.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))? {
                let (a, p, t) = row?;
                if let Some(a) = a {
                    replaced_audio.insert(a, t);
                }
                replaced_path.insert(p, t);
            }
        }
        let mut map = HashMap::new();
        let mut unmatched = Vec::new();
        // Plays that count, as everywhere else they are shown.
        let plays: HashMap<i64, usize> = self.state.plays.iter().filter(|p| p.counted).fold(HashMap::new(), |mut m, p| {
            *m.entry(p.t).or_default() += 1;
            m
        });
        let liked: HashSet<i64> = self.state.likes.iter().map(|x| x.0).collect();
        for t in &self.tracks {
            let found = t
                .audio_id
                .as_deref()
                .and_then(|a| by_audio.get(a).or_else(|| replaced_audio.get(a)))
                .or_else(|| t.mbid.as_deref().filter(|m| !m.is_empty()).and_then(|m| by_mbid.get(m)))
                .or_else(|| by_path.get(t.path.as_str()).or_else(|| replaced_path.get(&t.path)))
                .copied()
                .or_else(|| {
                    let (a, ti) = (norm(&t.artist), norm(&t.title));
                    by_name.get(&(a.as_str(), ti.as_str())).and_then(|v| v.iter().find(|(_, d)| (d - t.duration_ms).abs() <= 2000)).map(|x| x.0)
                });
            match found {
                Some(id) => {
                    map.insert(t.id, id);
                }
                None => unmatched.push((t.clone(), plays.get(&t.id).copied().unwrap_or(0), liked.contains(&t.id))),
            }
        }
        let unmatched_plays = unmatched.iter().map(|u| u.1).sum();
        let unmatched_likes = unmatched.iter().filter(|u| u.2).count();
        unmatched.sort_by_key(|u| std::cmp::Reverse((u.1, u.2)));
        let missing_playlists = self.playlists.iter().map(|(rel, _)| rel.clone()).filter(|rel| !lib.root.join(rel).exists()).collect();
        Ok(Preview { matched: map.len(), map, unmatched, unmatched_plays, unmatched_likes, missing_playlists })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Keep what is here and add what the backup has.
    Merge,
    /// Clear the user state here first.
    Replace,
}

#[derive(Debug, Clone, Copy)]
pub struct RestoreOptions {
    pub mode: Mode,
    pub analysis: bool,
    /// Write back playlists missing from the music folder.
    pub playlists: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// Plays added that count (skips and short listens are restored too, not counted here).
    pub plays: usize,
    /// Every playback added.
    pub listens: usize,
    pub likes: usize,
    pub lyrics_offsets: usize,
    pub mood_exclusions: usize,
    pub resume: usize,
    pub mixes: usize,
    pub playlist_covers: usize,
    pub artist_pictures: usize,
    pub analysis: usize,
    pub playlists_written: Vec<String>,
    /// Playlists of the backup that could not be written into the music folder.
    pub playlists_failed: Vec<String>,
    /// Tracks of the backup with no match (their state could not be restored).
    pub unmatched: usize,
}

/// Moves ids from the backup's library to this one.
struct Maps<'a> {
    tracks: &'a HashMap<i64, i64>,
    albums: HashMap<i64, i64>,
    artists: HashMap<i64, i64>,
    genres: HashMap<i64, i64>,
    playlists: HashMap<i64, i64>,
}

impl Maps<'_> {
    fn track(&self, id: i64) -> Option<i64> {
        self.tracks.get(&id).copied()
    }

    fn one(map: &HashMap<i64, i64>, id: &str) -> Option<i64> {
        id.parse::<i64>().ok().and_then(|i| map.get(&i).copied())
    }

    /// The same context with this library's ids; `None` when what it points at isn't here.
    fn context(&self, ctx: &str) -> Option<String> {
        let p: Vec<&str> = ctx.split(':').collect();
        let tracks = |list: &str| {
            let v: Vec<i64> = ids_of(list).into_iter().filter_map(|t| self.track(t)).collect();
            (!v.is_empty()).then(|| ids_text(&v))
        };
        match p.as_slice() {
            [kind @ ("album" | "artist" | "genre" | "playlist"), id] => {
                let map = match *kind {
                    "album" => &self.albums,
                    "artist" => &self.artists,
                    "genre" => &self.genres,
                    _ => &self.playlists,
                };
                Self::one(map, id).map(|n| format!("{kind}:{n}"))
            }
            ["radio", kind @ ("album" | "artist" | "genre" | "playlist"), id] => {
                let map = match *kind {
                    "album" => &self.albums,
                    "artist" => &self.artists,
                    "genre" => &self.genres,
                    _ => &self.playlists,
                };
                Self::one(map, id).map(|n| format!("radio:{kind}:{n}"))
            }
            ["radio", "track", id] => tracks(id).map(|t| format!("radio:track:{t}")),
            ["radio", "tracks", list] => tracks(list).map(|t| format!("radio:tracks:{t}")),
            ["similar", id] => tracks(id).map(|t| format!("similar:{t}")),
            ["mix", "genre", id] => Self::one(&self.genres, id).map(|n| format!("mix:genre:{n}")),
            ["genre", ..] | ["mix", ..] | ["radio", ..] | ["library", ..] | ["search", ..] | ["mood", ..] | ["decade", ..] | ["daily", ..]
            | ["discovery", ..] | ["forgotten", ..] => Some(ctx.to_string()),
            // Anything else (an older or unknown form) is dropped rather than misread.
            _ => None,
        }
    }

    /// A generated playlist's id ("genre:12" names a genre).
    fn mix_id(&self, id: &str) -> Option<String> {
        match id.split_once(':') {
            Some(("genre", g)) => Self::one(&self.genres, g).map(|n| format!("genre:{n}")),
            _ => Some(id.to_string()),
        }
    }
}

fn id_map(c: &Connection, sql: &str, theirs: &[(i64, String)]) -> anyhow::Result<HashMap<i64, i64>> {
    let mut q = c.prepare(sql)?;
    let here: HashMap<String, i64> = q.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, i64>(0)?)))?.collect::<Result<_, _>>()?;
    Ok(theirs.iter().filter_map(|(id, key)| here.get(key).map(|&n| (*id, n))).collect())
}

impl Library {
    /// Restore `b` as previewed. Runs in one transaction (all or nothing), then writes back
    /// missing playlists when asked.
    pub fn restore_backup(&self, b: &Backup, p: &Preview, o: RestoreOptions) -> anyhow::Result<RestoreReport> {
        let mut report = RestoreReport { unmatched: p.unmatched.len(), ..Default::default() };
        // Files first (outside the transaction; harmless if the restore then fails).
        let mut z = zip::ZipArchive::new(std::fs::File::open(&b.path)?)?;
        let covers_dir = self.paths.data.join("playlist-covers");
        let mut cover_files: HashMap<String, bool> = HashMap::new();
        for (_, file) in &b.state.playlist_covers {
            if !safe_file_name(file) {
                continue;
            }
            let ok = match read_entry(&mut z, &format!("images/playlist-covers/{file}"))? {
                Some(bytes) => {
                    std::fs::create_dir_all(&covers_dir)?;
                    let dest = covers_dir.join(file);
                    dest.exists() || vinile_playlists::write_atomic(&dest, &bytes).is_ok()
                }
                None => false,
            };
            cover_files.insert(file.clone(), ok);
        }
        let mut pictures: Vec<(String, crate::artwork::ArtInfo)> = Vec::new();
        for a in &b.state.artist_pictures {
            if !safe_file_name(&a.file) {
                continue;
            }
            if let Some(bytes) = read_entry(&mut z, &format!("images/artists/{}", a.file))? {
                let hash = crate::artwork::hash_bytes(&bytes);
                if let Ok(info) = self.art.render(&hash, &bytes) {
                    pictures.push((a.artist.clone(), info));
                }
            }
        }
        let tmp = TempDir::new_in(&self.paths.cache)?;
        let analysis_file = tmp.0.join("analysis.sqlite");
        // Copied straight to a file: for a large library it is hundreds of megabytes.
        let with_analysis = o.analysis && {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&analysis_file)?);
            let copied = copy_entry(&mut z, "analysis.sqlite", &mut f, MAX_ANALYSIS)?.is_some();
            f.flush()?;
            copied
        };

        let mut rows = |conn: &mut Connection| -> anyhow::Result<()> {
            let tx = conn.transaction()?;
            let maps = Maps {
                tracks: &p.map,
                albums: id_map(&tx, "SELECT id, key FROM albums", &b.ids.albums)?,
                artists: id_map(&tx, "SELECT id, norm FROM artists", &b.ids.artists)?,
                genres: id_map(&tx, "SELECT id, norm FROM genres", &b.ids.genres)?,
                playlists: id_map(&tx, "SELECT id, path FROM playlists", &b.ids.playlists)?,
            };
            if o.mode == Mode::Replace {
                tx.execute_batch(
                    "DELETE FROM play_events; DELETE FROM likes; DELETE FROM lyrics_offsets; DELETE FROM mood_exclusions; DELETE FROM duplicate_dismissals;
                     DELETE FROM resume; DELETE FROM mixes; DELETE FROM playlist_covers;
                     DELETE FROM artist_images WHERE source = 'user';",
                )?;
            }
            {
                let mut exists = tx.prepare("SELECT EXISTS(SELECT 1 FROM play_events WHERE track_id = ?1 AND started_at = ?2)")?;
                let mut ins = tx.prepare(
                    "INSERT INTO play_events(track_id, started_at, ms_played, duration_ms, context, end_reason, counted, skipped)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )?;
                for e in &b.state.plays {
                    let Some(t) = maps.track(e.t) else { continue };
                    if exists.query_row(params![t, e.at], |r| r.get::<_, bool>(0))? {
                        continue;
                    }
                    let ctx = e.ctx.as_deref().and_then(|c| maps.context(c));
                    ins.execute(params![t, e.at, e.ms, e.dur, ctx, e.end, e.counted, e.skipped])?;
                    report.listens += 1;
                    report.plays += e.counted as usize;
                }
            }
            for &(t, at) in &b.state.likes {
                if let Some(t) = maps.track(t) {
                    report.likes += tx.execute("INSERT OR IGNORE INTO likes(track_id, liked_at) VALUES (?1, ?2)", params![t, at])?;
                }
            }
            for &(t, off) in &b.state.lyrics_offsets {
                if let Some(t) = maps.track(t) {
                    report.lyrics_offsets += tx.execute("INSERT OR IGNORE INTO lyrics_offsets(track_id, offset_ms) VALUES (?1, ?2)", params![t, off])?;
                }
            }
            for (t, mood) in &b.state.mood_exclusions {
                if let Some(t) = maps.track(*t) {
                    report.mood_exclusions += tx.execute("INSERT OR IGNORE INTO mood_exclusions(track_id, mood) VALUES (?1, ?2)", params![t, mood])?;
                }
            }
            for &(a, b2, at) in &b.state.duplicate_dismissals {
                if let (Some(a), Some(b2)) = (maps.track(a), maps.track(b2))
                    && a != b2
                {
                    tx.execute("INSERT OR IGNORE INTO duplicate_dismissals(a, b, at) VALUES (?1, ?2, ?3)", params![a.min(b2), a.max(b2), at])?;
                }
            }
            for r in &b.state.resume {
                let (Some(ctx), Some(t)) = (maps.context(&r.context), maps.track(r.track)) else { continue };
                let heard: Vec<i64> = r.heard.iter().filter_map(|&h| maps.track(h)).collect();
                // The newer of the two wins.
                let newer: Option<i64> = tx.query_row("SELECT updated_at FROM resume WHERE context = ?1", [&ctx], |x| x.get(0)).optional()?;
                if newer.is_some_and(|u| u >= r.updated_at) {
                    continue;
                }
                report.resume += tx.execute(
                    "INSERT OR REPLACE INTO resume(context, track_id, position_ms, finished, shuffled, heard, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![ctx, t, r.position_ms, r.finished, r.shuffled, ids_text(&heard), r.updated_at],
                )?;
            }
            for m in &b.state.mixes {
                let Some(id) = maps.mix_id(&m.id) else { continue };
                let tracks: Vec<i64> = m.tracks.iter().filter_map(|&t| maps.track(t)).collect();
                if tracks.is_empty() {
                    continue;
                }
                report.mixes += tx.execute(
                    "INSERT OR IGNORE INTO mixes(id, period, analysed, title, subtitle, tracks, built_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![id, m.period, m.analysed, m.title, m.subtitle, ids_text(&tracks), m.built_at],
                )?;
            }
            for (path, file) in &b.state.playlist_covers {
                if cover_files.get(file).copied().unwrap_or(false) {
                    report.playlist_covers += tx.execute("INSERT OR IGNORE INTO playlist_covers(path, file) VALUES (?1, ?2)", params![path, file])?;
                }
            }
            for (artist, info) in &pictures {
                let Some(aid): Option<i64> = tx.query_row("SELECT id FROM artists WHERE norm = ?1", [artist], |r| r.get(0)).optional()? else { continue };
                let mine: bool = tx
                    .query_row("SELECT source = 'user' FROM artist_images WHERE artist_id = ?1", [aid], |r| r.get(0))
                    .optional()?
                    .unwrap_or(false);
                if mine {
                    continue;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO artwork(hash, width, height, tint, accent) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![info.hash, info.width, info.height, crate::palette::Palette::hex(info.palette.tint), crate::palette::Palette::hex(info.palette.accent)],
                )?;
                tx.execute(
                    "INSERT INTO artist_images(artist_id, hash, source, url, fetched_at) VALUES (?1, ?2, 'user', '', ?3)
                     ON CONFLICT(artist_id) DO UPDATE SET hash = ?2, source = 'user', url = '', fetched_at = ?3",
                    params![aid, info.hash, now_ms()],
                )?;
                report.artist_pictures += 1;
            }
            if with_analysis {
                // A row here wins unless the backup's comes from a newer analysis version.
                // Columns by name, so a backup made before a column was added still restores.
                report.analysis = tx.execute(
                    "INSERT OR REPLACE INTO main.analysis(audio_id, version, analysed_at, seconds, error, embedding, styles, moods, bliss)
                     SELECT b.audio_id, b.version, b.analysed_at, b.seconds, b.error, b.embedding, b.styles, b.moods, b.bliss FROM bk.analysis b
                     WHERE NOT EXISTS (SELECT 1 FROM main.analysis m WHERE m.audio_id = b.audio_id AND m.version >= b.version)",
                    [],
                )?;
                tx.execute(
                    "INSERT OR REPLACE INTO main.maest(audio_id, version, analysed_at, seconds, error, embedding)
                     SELECT b.audio_id, b.version, b.analysed_at, b.seconds, b.error, b.embedding FROM bk.maest b
                     WHERE NOT EXISTS (SELECT 1 FROM main.maest m WHERE m.audio_id = b.audio_id AND m.version >= b.version)",
                    [],
                )?;
            }
            tx.commit()?;
            Ok(())
        };
        {
            let mut conn = self.writer();
            if with_analysis {
                // Left attached if a restore panicked; this one could not attach its own.
                let _ = conn.execute("DETACH DATABASE bk", []);
                conn.execute("ATTACH DATABASE ?1 AS bk", [analysis_file.to_string_lossy()])?;
            }
            let result = rows(&mut conn);
            // Whether or not it worked: every later restore uses this connection too.
            if with_analysis && let Err(e) = conn.execute("DETACH DATABASE bk", []) {
                tracing::warn!("the backup's analysis stays attached: {e}");
            }
            result?;
        }
        drop(tmp);

        // Playlists missing from the music folder, written back as they were (never over an
        // existing file, and only into folders that exist).
        if o.playlists {
            let mut written = Vec::new();
            for (rel, bytes) in &b.playlists {
                let dest = self.root.join(rel);
                if !safe_playlist_path(rel) || dest.exists() || !dest.parent().is_some_and(Path::is_dir) {
                    continue;
                }
                // The rest is restored by now: one that can't be written (a read-only music
                // folder) doesn't undo that.
                if let Err(e) = vinile_playlists::write_atomic(&dest, bytes) {
                    tracing::warn!("{rel}: could not be written back: {e}");
                    report.playlists_failed.push(rel.clone());
                    continue;
                }
                written.push(dest);
                report.playlists_written.push(rel.clone());
            }
            if !written.is_empty() {
                self.apply(&written, false)?;
            }
        }
        Ok(report)
    }

    /// Backups in `dir`, newest first.
    pub fn list_backups(dir: &Path) -> Vec<(PathBuf, std::time::SystemTime, u64)> {
        let mut v: Vec<(PathBuf, std::time::SystemTime, u64)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "zip"))
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((e.path(), m.modified().ok()?, m.len()))
            })
            .collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same backup with another file as its analysis.
    fn with_analysis_file(from: &Path, to: &Path, analysis: &Path) {
        let mut z = zip::ZipArchive::new(std::fs::File::open(from).unwrap()).unwrap();
        let mut out = zip::ZipWriter::new(std::fs::File::create(to).unwrap());
        for i in 0..z.len() {
            let f = z.by_index(i).unwrap();
            if f.name() != "analysis.sqlite" {
                out.raw_copy_file(f).unwrap();
            }
        }
        out.start_file("analysis.sqlite", zip::write::FileOptions::default()).unwrap();
        out.write_all(&std::fs::read(analysis).unwrap()).unwrap();
        out.finish().unwrap();
    }

    #[test]
    fn a_restore_that_fails_does_not_stop_the_next_one() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Music");
        std::fs::create_dir_all(&root).unwrap();
        let (lib, _rx) = Library::open(&root, crate::AppPaths::under(&t.path().join("app")), crate::Options::default()).unwrap();
        lib.save_analysis("some-audio", 1, 30.0, Err("test row")).unwrap();
        let good = t.path().join("good.zip");
        lib.export_backup(&good, &ExportOptions { analysis: true, playlists: true, settings: None }).unwrap();
        // One whose analysis is a database without the tables, and one where it isn't a database.
        let empty = t.path().join("empty.sqlite");
        Connection::open(&empty).unwrap().execute_batch("CREATE TABLE other(x)").unwrap();
        let junk = t.path().join("junk.sqlite");
        std::fs::write(&junk, [7u8; 5000]).unwrap();
        for bad in [empty, junk] {
            let zip = t.path().join("bad.zip");
            with_analysis_file(&good, &zip, &bad);
            let b = read_backup(&zip).unwrap();
            let p = b.preview(&lib).unwrap();
            let all = RestoreOptions { mode: Mode::Merge, analysis: true, playlists: true };
            assert!(lib.restore_backup(&b, &p, all).is_err());
            lib.clear_analysis().unwrap();
            let b = read_backup(&good).unwrap();
            let all = RestoreOptions { mode: Mode::Merge, analysis: true, playlists: true };
            assert_eq!(lib.restore_backup(&b, &p, all).unwrap().analysis, 1);
        }
        let left: Vec<_> = std::fs::read_dir(&lib.paths.cache).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().starts_with(".vinile-tmp")).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn an_entry_past_the_limit_is_an_error_not_cut_short() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b.zip");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
        z.start_file("a", zip::write::FileOptions::default()).unwrap();
        z.write_all(&[7u8; 100]).unwrap();
        z.finish().unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&p).unwrap()).unwrap();
        let mut out = Vec::new();
        assert_eq!(copy_entry(&mut z, "a", &mut out, 100).unwrap(), Some(100));
        assert_eq!(out, [7u8; 100]);
        assert!(copy_entry(&mut z, "a", &mut Vec::new(), 99).is_err());
        assert_eq!(copy_entry(&mut z, "b", &mut Vec::new(), 99).unwrap(), None);
    }

    #[test]
    fn contexts_move_to_the_new_ids() {
        let tracks: HashMap<i64, i64> = [(1, 101), (2, 102)].into();
        let m = Maps {
            tracks: &tracks,
            albums: [(5, 50)].into(),
            artists: [(7, 70)].into(),
            genres: [(9, 90)].into(),
            playlists: [(3, 30)].into(),
        };
        assert_eq!(m.context("album:5").as_deref(), Some("album:50"));
        assert_eq!(m.context("album:6"), None);
        assert_eq!(m.context("radio:artist:7").as_deref(), Some("radio:artist:70"));
        assert_eq!(m.context("radio:tracks:1,3,2").as_deref(), Some("radio:tracks:101,102"));
        assert_eq!(m.context("similar:2").as_deref(), Some("similar:102"));
        assert_eq!(m.context("mix:genre:9").as_deref(), Some("mix:genre:90"));
        assert_eq!(m.context("mix:daily:2").as_deref(), Some("mix:daily:2"));
        assert_eq!(m.context("library:liked").as_deref(), Some("library:liked"));
        assert_eq!(m.context("radio:mood:happy").as_deref(), Some("radio:mood:happy"));
        assert_eq!(m.context("playlist:3").as_deref(), Some("playlist:30"));
        assert_eq!(m.context("recents:4"), None);
        assert_eq!(m.mix_id("genre:9").as_deref(), Some("genre:90"));
        assert_eq!(m.mix_id("decade:1990").as_deref(), Some("decade:1990"));
    }

    #[test]
    fn paths_from_a_backup_are_checked() {
        assert!(safe_playlist_path("Liked.m3u8"));
        assert!(safe_playlist_path("Lists/Road trip.m3u"));
        assert!(!safe_playlist_path("../outside.m3u8"));
        assert!(!safe_playlist_path("/etc/passwd.m3u8"));
        assert!(!safe_playlist_path("song.flac"));
        assert!(safe_file_name("cover-3.jpg"));
        assert!(!safe_file_name("../x.jpg"));
        assert!(!safe_file_name(".hidden"));
    }
}
