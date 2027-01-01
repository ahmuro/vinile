//! Reading a copy of the desktop's library: what the lists need, and how long each part takes.
//! `load` is a shortened `Store::load` from the desktop app (same queries, no artwork).

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use rusqlite::Connection;
use vinile_library::listening::{self, Range};
use vinile_library::{Library, db, insights};
use vinile_radio::{Features, Index};

use crate::CoreError;

#[derive(uniffi::Record)]
pub struct Track {
    pub id: i64,
    /// Path inside the music folder.
    pub rel: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
    pub codec: String,
    pub plays: i64,
}

#[derive(uniffi::Record)]
pub struct Timing {
    pub what: String,
    pub ms: f64,
}

/// Lower case, without accents, as the desktop's search and sorting do it.
fn fold(s: &str) -> String {
    deunicode::deunicode(s).to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sort_key(s: &str) -> String {
    let f = fold(s);
    f.strip_prefix("the ").map(str::to_string).unwrap_or(f)
}

/// Every track, in the order the desktop's Tracks page shows, and the sizes of the rest.
fn load(c: &Connection) -> anyhow::Result<(Vec<Track>, String)> {
    let names = |sql: &str| -> anyhow::Result<HashMap<i64, String>> {
        let mut q = c.prepare(sql)?;
        Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?)
    };
    let artists = names("SELECT id, name FROM artists")?;
    let genres = names("SELECT id, name FROM genres")?;
    let mut q = c.prepare("SELECT id, title, artist_display FROM albums")?;
    let albums: HashMap<i64, (String, String)> =
        q.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<Result<_, _>>()?;
    let mut credits: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
    let mut q = c.prepare(
        "SELECT ta.track_id, ta.artist_id, ar.name FROM track_artists ta
         JOIN artists ar ON ar.id = ta.artist_id ORDER BY ta.track_id, ta.position",
    )?;
    for r in q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))? {
        let (t, a, n) = r?;
        credits.entry(t).or_default().push((a, n));
    }
    let stats = Library::play_stats(c)?;
    let likes = Library::likes(c)?;
    let mut q = c.prepare(
        "SELECT t.id, t.path, t.title, t.artist_display, t.album_id, t.disc_no, t.track_no, t.duration_ms, t.codec,
                w.tint, w.accent
         FROM tracks t LEFT JOIN artwork w ON w.hash = t.art_hash WHERE t.missing_since IS NULL",
    )?;
    let mut tracks: Vec<(_, Track)> = q
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let (album, album_artist) =
                r.get::<_, Option<i64>>(4)?.and_then(|a| albums.get(&a).cloned()).unwrap_or_default();
            let title: String = r.get(2)?;
            let key = (
                sort_key(&album_artist),
                sort_key(&album),
                r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                sort_key(&title),
            );
            let plays = stats.get(&id).map_or(0, |s| s.plays);
            let t = Track {
                id,
                rel: r.get(1)?,
                title,
                artist: r.get(3)?,
                album,
                duration_ms: r.get(7)?,
                codec: r.get(8)?,
                plays,
            };
            Ok((key, t))
        })?
        .collect::<Result<_, _>>()?;
    tracks.sort_by(|a, b| a.0.cmp(&b.0));
    let mut q = c.prepare("SELECT location, track_id FROM playlist_entries ORDER BY playlist_id, position")?;
    let entries = q
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?
        .len();
    let sizes = format!(
        "{} tracks, {} albums, {} artists, {} genres, {} playlist entries, {} likes",
        tracks.len(), albums.len(), artists.len(), genres.len(), entries, likes.len()
    );
    Ok((tracks.into_iter().map(|(_, t)| t).collect(), sizes))
}

/// Everything in the library, for the list.
#[uniffi::export]
pub fn tracks(db_path: String) -> Result<Vec<Track>, CoreError> {
    let c = db::open_reader(Path::new(&db_path))?;
    Ok(load(&c)?.0)
}

/// Drop the file's pages from memory, so the next read comes from storage (no root needed).
fn forget_pages(path: &Path) {
    use std::os::fd::AsRawFd;
    if let Ok(f) = std::fs::File::open(path) {
        unsafe {
            libc::fsync(f.as_raw_fd());
            libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
        }
    }
}

/// Times each step once with nothing in memory, then `rounds` times (the median counts).
#[uniffi::export]
pub fn timings(db_path: String, rounds: u32) -> Result<Vec<Timing>, CoreError> {
    Ok(measure(Path::new(&db_path), rounds.max(1) as usize)?)
}

fn measure(path: &Path, rounds: usize) -> anyhow::Result<Vec<Timing>> {
    let mut out: Vec<Timing> = Vec::new();
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64;

    forget_pages(path);
    let t = Instant::now();
    drop(db::open_writer(path)?);
    out.push(Timing { what: "open, from storage".into(), ms: ms(t) });
    forget_pages(path);
    let t = Instant::now();
    let c = db::open_reader(path)?;
    let (_, sizes) = load(&c)?;
    out.push(Timing { what: format!("lists, from storage ({sizes})"), ms: ms(t) });
    drop(c);

    let mut runs: Vec<(&str, Vec<f64>)> = Vec::new();
    let mut add = |what: &'static str, v: f64| match runs.iter_mut().find(|r| r.0 == what) {
        Some(r) => r.1.push(v),
        None => runs.push((what, vec![v])),
    };
    for _ in 0..rounds {
        let t = Instant::now();
        drop(db::open_writer(path)?);
        add("open and check the version", ms(t));

        let c = db::open_reader(path)?;
        let t = Instant::now();
        std::hint::black_box(load(&c)?);
        add("lists", ms(t));

        let t = Instant::now();
        std::hint::black_box(insights::compute(&c)?);
        add("Insights", ms(t));

        let t = Instant::now();
        std::hint::black_box(listening::compute(&c, now, &[Range::Months12])?);
        add("listening stats, one range", ms(t));

        let t = Instant::now();
        let data = Library::load_analysis(&c)?;
        let maest = Library::load_maest(&c)?;
        add("radio: read the analysis", ms(t));
        let feats: Vec<Features> = data
            .iter()
            .map(|(id, a)| Features {
                id: *id,
                embedding: &a.embedding,
                maest: maest.get(id).map(Vec::as_slice),
                moods: &a.moods,
                bliss: a.bliss.as_deref(),
            })
            .collect();
        let t = Instant::now();
        let ix = Index::build(&feats, true);
        add("radio: build the index", ms(t));
        let ids: Vec<i64> = ix.ids().iter().copied().filter(|&i| ix.has_vector(i)).step_by(97).collect();
        let t = Instant::now();
        for &id in &ids {
            std::hint::black_box(ix.similar(id, 150, |_| false));
        }
        add("radio: one search", ms(t) / ids.len().max(1) as f64);
    }
    for (what, mut v) in runs {
        v.sort_by(f64::total_cmp);
        out.push(Timing { what: what.into(), ms: v[v.len() / 2] });
    }
    Ok(out)
}
