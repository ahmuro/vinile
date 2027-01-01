//! Insights (its own page in the app): facts about the collection, computed from the database on
//! a reader connection. Every problem names its tracks or album, so the UI can open them.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::Connection;

use crate::model::norm;

#[derive(Debug, Default, Clone)]
pub struct Insights {
    pub basic: Basic,
    pub hygiene: Hygiene,
    pub quality: Quality,
    pub shape: Shape,
    pub listening: Listening,
    /// Files that may have been replaced by a new version, waiting for a look.
    pub replace_suggestions: Vec<crate::replace::Suggestion>,
    /// Replacements done lately (not undone), newest first.
    pub replaced: Vec<crate::replace::Replacement>,
}

#[derive(Debug, Default, Clone)]
pub struct Basic {
    pub tracks: i64,
    pub albums: i64,
    pub artists: i64,
    pub album_artists: i64,
    pub playlists: i64,
    pub duration_ms: i64,
    pub size: i64,
}

/// Tracks with the same problem, grouped by album (`None`: tracks without an album).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByAlbum {
    pub album: Option<i64>,
    pub tracks: Vec<i64>,
}

#[derive(Debug, Clone)]
pub struct LowRes {
    pub album: i64,
    pub track: i64,
    pub width: i64,
    pub height: i64,
}

/// An album whose tracks carry different years: (year, its tracks), most tracks first.
#[derive(Debug, Clone)]
pub struct MixedYears {
    pub album: i64,
    pub years: Vec<(i32, Vec<i64>)>,
}

/// One album in one folder that the tags split in two or more (album artist or the
/// compilation flag differs between its tracks).
#[derive(Debug, Clone)]
pub struct SplitAlbum {
    pub title: String,
    pub folder: String,
    pub albums: Vec<i64>,
}

/// A track whose file went missing.
pub type Vanished = crate::replace::Gone;

#[derive(Debug, Clone)]
pub struct BrokenEntry {
    pub playlist: i64,
    pub position: i64,
    pub location: String,
}

#[derive(Debug, Default, Clone)]
pub struct Hygiene {
    pub no_artwork: Vec<ByAlbum>,
    pub no_year: Vec<ByAlbum>,
    pub no_track_no: Vec<ByAlbum>,
    pub no_genre: Vec<ByAlbum>,
    pub no_album: Vec<i64>,
    pub no_mbid: Vec<ByAlbum>,
    pub low_res_covers: Vec<LowRes>,
    /// Groups of tracks that look like the same recording twice (same audio, or the same
    /// artist and title within 2 s).
    pub duplicates: Vec<Vec<i64>>,
    /// Groups left out of `duplicates` because the user checked them.
    pub duplicates_dismissed: usize,
    pub mixed_years: Vec<MixedYears>,
    pub split_albums: Vec<SplitAlbum>,
    pub vanished: Vec<Vanished>,
    pub broken_entries: Vec<BrokenEntry>,
}

impl Hygiene {
    pub fn count(v: &[ByAlbum]) -> usize {
        v.iter().map(|g| g.tracks.len()).sum()
    }
}

/// A slice of the collection: how many tracks and bytes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Share {
    pub label: String,
    pub tracks: i64,
    pub bytes: i64,
}

/// How the sources of a mixed album differ, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mix {
    /// Lossless tracks next to lossy ones.
    LosslessAndLossy,
    /// Lossy tracks at clearly different bitrates (the best at least 1.5 × the worst).
    Bitrates,
    /// Similar quality from different sources: codec, sample rate or resolution.
    Formats,
}

/// Tracks of an album that seem to come from the same source.
#[derive(Debug, Clone)]
pub struct Source {
    /// "FLAC 16/44.1", "MP3 128", "AAC 248–304", "MP3 320 · 48 kHz".
    pub label: String,
    pub lossless: bool,
    pub tracks: Vec<i64>,
    /// For ordering by quality (higher is better).
    pub score: i64,
}

#[derive(Debug, Clone)]
pub struct MixedAlbum {
    pub album: i64,
    pub kind: Mix,
    /// The main source first (most tracks; on a tie the better one), then the rest by quality.
    pub sources: Vec<Source>,
    /// Tracks outside the main source: the likely leftovers from elsewhere.
    pub odd: Vec<i64>,
}

#[derive(Debug, Default, Clone)]
pub struct Quality {
    pub lossless: Share,
    pub lossy: Share,
    pub codecs: Vec<Share>,
    pub sample_rates: Vec<Share>,
    /// Lossless tracks only.
    pub bit_depths: Vec<Share>,
    /// Lossy tracks only.
    pub bitrates: Vec<Share>,
    /// Worst mixes first.
    pub mixed_albums: Vec<MixedAlbum>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Decade {
    pub decade: i32,
    pub owned: i64,
    pub plays: i64,
    /// Average album length (ms) for albums of that decade.
    pub album_avg_ms: i64,
}

#[derive(Debug, Default, Clone)]
pub struct Shape {
    /// Albums per release year.
    pub years: Vec<(i32, i64)>,
    pub decades: Vec<Decade>,
    /// Artists with 1, 2–4, 5–9 and 10+ tracks.
    pub artist_sizes: [i64; 4],
    /// Artists with 10+ tracks: (artist id, tracks), most first.
    pub big_artists: Vec<(i64, i64)>,
    pub longest: Vec<i64>,
    pub shortest: Vec<i64>,
    /// (album id, duration ms).
    pub longest_album: Option<(i64, i64)>,
}

#[derive(Debug, Default, Clone)]
pub struct Listening {
    /// Counted plays by local hour.
    pub by_hour: [i64; 24],
    /// Counted plays by weekday, Monday first.
    pub by_weekday: [i64; 7],
    pub plays: i64,
    /// Playbacks recorded by Vinile (imported history has no skips), and how many were skips.
    pub events: i64,
    pub skips: i64,
    /// (artist id, counted plays), most first.
    pub top_30d: Vec<(i64, i64)>,
    pub top_all: Vec<(i64, i64)>,
}

impl Listening {
    pub fn skip_rate(&self) -> Option<f64> {
        (self.events > 0).then(|| self.skips as f64 / self.events as f64)
    }
}

/// One track's quality, enough to tell sources apart.
#[derive(Debug, Clone)]
pub struct Format {
    pub id: i64,
    pub codec: String,
    pub lossless: bool,
    pub sample_rate: i64,
    pub bit_depth: Option<i64>,
    pub bitrate: i64,
}

struct Row {
    id: i64,
    path: String,
    title: String,
    artist: String,
    album: Option<i64>,
    genre: Option<i64>,
    track_no: Option<i64>,
    /// Original year when tagged, else the release year (for the collection's shape).
    year: Option<i32>,
    /// The release year tag only (for consistency within an album: a best-of keeps one
    /// release year while its tracks' original years differ).
    release_year: Option<i32>,
    duration_ms: i64,
    size: i64,
    audio_id: Option<String>,
    mbid: Option<String>,
    art: Option<String>,
    art_size: Option<(i64, i64)>,
    format: Format,
}

fn khz(rate: i64) -> String {
    let k = rate as f64 / 1000.0;
    if k.fract() == 0.0 { format!("{k:.0}") } else { format!("{k:.1}") }
}

/// The local hour (0–23) and weekday (0 = Monday) of a time, in this computer's time zone.
/// The zone's offset is looked up per hour of UTC, not for each play: SQLite's
/// `strftime(…, 'localtime')` over 120,000 plays took 110 ms, more than the rest of Insights.
#[derive(Default)]
struct LocalClock {
    offsets: HashMap<i64, i64>,
}

impl LocalClock {
    fn hour_and_weekday(&mut self, ms: i64) -> (usize, usize) {
        let s = ms.div_euclid(1000);
        let hour_start = s.div_euclid(3600) * 3600;
        let (a, b) = (self.offset_at(hour_start), self.offset_at(hour_start + 3600));
        // The same at both ends: the hour's offset. Otherwise the clocks change in this hour
        // (in the middle of it, in zones half an hour off UTC): this very time's.
        let local = s + if a == b { a } else { utc_offset(s) };
        // 1970-01-01 was a Thursday (3, counting from Monday).
        (local.rem_euclid(86_400) as usize / 3600, (local.div_euclid(86_400) + 3).rem_euclid(7) as usize)
    }

    fn offset_at(&mut self, s: i64) -> i64 {
        *self.offsets.entry(s).or_insert_with(|| utc_offset(s))
    }
}

/// This computer's offset from UTC at that time (seconds east), daylight saving included.
fn utc_offset(at_s: i64) -> i64 {
    let t = at_s as libc::time_t;
    // SAFETY: localtime_r only writes the `tm` it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff as i64
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn median(v: &[i64]) -> i64 {
    let mut s = v.to_vec();
    s.sort_unstable();
    s.get(s.len() / 2).copied().unwrap_or(0)
}

/// Group an album's tracks by source. Lossless tracks group by codec, bit depth and sample
/// rate. Lossy tracks group by codec and sample rate, then by bitrate: sorted, a new group
/// starts where a bitrate is over 25 % above the one before (VBR spreads stay together, 128 and
/// 256 don't). `None` when it all looks like one source.
pub fn mixed_album(album: i64, tracks: &[Format]) -> Option<MixedAlbum> {
    if tracks.len() < 2 {
        return None;
    }
    let mut lossless: BTreeMap<(String, Option<i64>, i64), Vec<&Format>> = BTreeMap::new();
    let mut lossy: BTreeMap<(String, i64), Vec<&Format>> = BTreeMap::new();
    for t in tracks {
        if t.lossless {
            lossless.entry((t.codec.clone(), t.bit_depth, t.sample_rate)).or_default().push(t);
        } else {
            lossy.entry((t.codec.clone(), t.sample_rate)).or_default().push(t);
        }
    }
    let mut sources: Vec<Source> = Vec::new();
    for ((codec, bits, rate), v) in lossless {
        let label = match bits {
            Some(b) => format!("{codec} {b}/{}", khz(rate)),
            None => format!("{codec} · {} kHz", khz(rate)),
        };
        let score = 100_000 + bits.unwrap_or(16) * 1000 + rate / 1000;
        sources.push(Source { label, lossless: true, tracks: v.iter().map(|t| t.id).collect(), score });
    }
    for ((codec, rate), mut v) in lossy {
        v.sort_by_key(|t| t.bitrate);
        let mut runs: Vec<Vec<&Format>> = Vec::new();
        for t in v {
            match runs.last_mut() {
                Some(run) if (t.bitrate as f64) <= run.last().unwrap().bitrate.max(1) as f64 * 1.25 => run.push(t),
                _ => runs.push(vec![t]),
            }
        }
        for run in runs {
            let (lo, hi) = (run[0].bitrate, run[run.len() - 1].bitrate);
            let rates = if hi - lo <= 4 { format!("{}", median(&run.iter().map(|t| t.bitrate).collect::<Vec<_>>())) } else { format!("{lo}–{hi}") };
            let mut label = format!("{codec} {rates}");
            if rate != 44_100 {
                label.push_str(&format!(" · {} kHz", khz(rate)));
            }
            let score = median(&run.iter().map(|t| t.bitrate).collect::<Vec<_>>());
            sources.push(Source { label, lossless: false, tracks: run.iter().map(|t| t.id).collect(), score });
        }
    }
    if sources.len() < 2 {
        return None;
    }
    sources.sort_by_key(|s| std::cmp::Reverse((s.tracks.len(), s.score)));
    let main = sources.remove(0);
    sources.sort_by_key(|s| std::cmp::Reverse(s.score));
    sources.insert(0, main);
    let odd: Vec<i64> = sources[1..].iter().flat_map(|s| s.tracks.iter().copied()).collect();
    let any_lossless = sources.iter().any(|s| s.lossless);
    let any_lossy = sources.iter().any(|s| !s.lossless);
    let lossy_scores: Vec<i64> = sources.iter().filter(|s| !s.lossless).map(|s| s.score.max(1)).collect();
    let spread = match (lossy_scores.iter().max(), lossy_scores.iter().min()) {
        (Some(&hi), Some(&lo)) => hi as f64 / lo as f64,
        _ => 1.0,
    };
    let kind = if any_lossless && any_lossy {
        Mix::LosslessAndLossy
    } else if spread >= 1.5 {
        Mix::Bitrates
    } else {
        Mix::Formats
    };
    Some(MixedAlbum { album, kind, sources, odd })
}

fn group_by_album(rows: &[Row], f: impl Fn(&Row) -> bool) -> Vec<ByAlbum> {
    let mut by: BTreeMap<Option<i64>, Vec<i64>> = BTreeMap::new();
    for r in rows.iter().filter(|r| f(r)) {
        by.entry(r.album).or_default().push(r.id);
    }
    let mut v: Vec<ByAlbum> = by.into_iter().map(|(album, tracks)| ByAlbum { album, tracks }).collect();
    v.sort_by_key(|g| (g.album.is_none(), std::cmp::Reverse(g.tracks.len())));
    v
}

fn share(label: String, rows: &[&Row]) -> Share {
    Share { label, tracks: rows.len() as i64, bytes: rows.iter().map(|r| r.size).sum() }
}

fn shares<K: Ord>(rows: &[Row], key: impl Fn(&Row) -> Option<K>, label: impl Fn(&K) -> String) -> Vec<Share> {
    let mut by: BTreeMap<K, Vec<&Row>> = BTreeMap::new();
    for r in rows {
        if let Some(k) = key(r) {
            by.entry(k).or_default().push(r);
        }
    }
    let mut v: Vec<Share> = by.iter().map(|(k, rs)| share(label(k), rs)).collect();
    v.sort_by_key(|s| std::cmp::Reverse(s.tracks));
    v
}

/// Every pair (a < b) of a group sorted by id.
/// Two tracks with the same artist and title are taken for copies of one song when their lengths
/// differ by no more than this.
pub(crate) const COPY_MS: i64 = 2_000;

fn pairs(g: &[i64]) -> impl Iterator<Item = (i64, i64)> + '_ {
    g.iter().enumerate().flat_map(move |(i, &a)| g[i + 1..].iter().map(move |&b| (a.min(b), a.max(b))))
}

impl crate::Library {
    /// "Probable duplicates": the user checked this group. Returns the pairs newly marked
    /// (for Undo).
    pub fn dismiss_duplicates(&self, group: &[i64]) -> anyhow::Result<Vec<(i64, i64)>> {
        let conn = self.writer();
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        let mut q = conn.prepare("INSERT OR IGNORE INTO duplicate_dismissals(a, b, at) VALUES (?1, ?2, ?3)")?;
        let mut added = Vec::new();
        for (a, b) in pairs(group) {
            if a != b && q.execute(rusqlite::params![a, b, at])? > 0 {
                added.push((a, b));
            }
        }
        Ok(added)
    }

    /// Undo of a dismissal: the pairs it marked count as unchecked again.
    pub fn undismiss_duplicates(&self, pairs: &[(i64, i64)]) -> anyhow::Result<()> {
        let conn = self.writer();
        let mut q = conn.prepare("DELETE FROM duplicate_dismissals WHERE a = ?1 AND b = ?2")?;
        for (a, b) in pairs {
            q.execute([a, b])?;
        }
        Ok(())
    }

    /// Every checked group shows again. Returns what was there (for Undo).
    pub fn clear_duplicate_dismissals(&self) -> anyhow::Result<Vec<(i64, i64, i64)>> {
        let conn = self.writer();
        let all: Vec<(i64, i64, i64)> = {
            let mut q = conn.prepare("SELECT a, b, at FROM duplicate_dismissals")?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?
        };
        conn.execute("DELETE FROM duplicate_dismissals", [])?;
        Ok(all)
    }

    /// Undo of clearing: the pairs are marked again, with their first time.
    pub fn restore_duplicate_dismissals(&self, rows: &[(i64, i64, i64)]) -> anyhow::Result<()> {
        let conn = self.writer();
        let mut q = conn.prepare("INSERT OR IGNORE INTO duplicate_dismissals(a, b, at) VALUES (?1, ?2, ?3)")?;
        for (a, b, at) in rows {
            // A track may have gone since (its pairs went with it).
            let _ = q.execute(rusqlite::params![a, b, at]);
        }
        Ok(())
    }
}

/// Covers smaller than this (the short side, px) are listed as small.
pub const SMALL_COVER: i64 = 600;

pub fn compute(c: &Connection) -> anyhow::Result<Insights> {
    let mut q = c.prepare(
        "SELECT t.id, t.path, t.title, t.artist_display, t.album_id, t.genre_id, t.track_no,
                COALESCE(t.original_year, t.year), t.duration_ms, t.size, t.audio_id, t.mb_recording_id,
                t.art_hash, w.width, w.height, t.codec, t.lossless, t.sample_rate, t.bit_depth, t.bitrate, t.year
         FROM tracks t LEFT JOIN artwork w ON w.hash = t.art_hash
         WHERE t.missing_since IS NULL",
    )?;
    let rows: Vec<Row> = q
        .query_map([], |r| {
            let w: Option<i64> = r.get(13)?;
            let h: Option<i64> = r.get(14)?;
            Ok(Row {
                id: r.get(0)?,
                path: r.get(1)?,
                title: r.get(2)?,
                artist: r.get(3)?,
                album: r.get(4)?,
                genre: r.get(5)?,
                track_no: r.get(6)?,
                year: r.get(7)?,
                release_year: r.get(20)?,
                duration_ms: r.get(8)?,
                size: r.get(9)?,
                audio_id: r.get(10)?,
                mbid: r.get::<_, Option<String>>(11)?.filter(|s| !s.is_empty()),
                art: r.get(12)?,
                art_size: w.zip(h),
                format: Format {
                    id: r.get(0)?,
                    codec: r.get(15)?,
                    lossless: r.get(16)?,
                    sample_rate: r.get::<_, Option<i64>>(17)?.unwrap_or(44_100),
                    bit_depth: r.get(18)?,
                    bitrate: r.get::<_, Option<i64>>(19)?.unwrap_or(0),
                },
            })
        })?
        .collect::<Result<_, _>>()?;
    drop(q);

    // Albums: (title, compilation) for those with tracks present.
    let mut q = c.prepare("SELECT id, title, compilation, artist_id FROM albums")?;
    let albums: HashMap<i64, (String, bool, Option<i64>)> =
        q.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?.collect::<Result<_, _>>()?;
    drop(q);
    let mut album_tracks: BTreeMap<i64, Vec<&Row>> = BTreeMap::new();
    for r in &rows {
        if let Some(a) = r.album {
            album_tracks.entry(a).or_default().push(r);
        }
    }

    // Primary artist of each track (first credit), and every credited artist.
    let mut q = c.prepare("SELECT track_id, artist_id, position FROM track_artists")?;
    let mut primary: HashMap<i64, i64> = HashMap::new();
    let mut credited: HashMap<i64, i64> = HashMap::new(); // artist → tracks
    let present: HashSet<i64> = rows.iter().map(|r| r.id).collect();
    for x in q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))? {
        let (t, a, pos) = x?;
        if pos == 0 {
            primary.insert(t, a);
        }
        if present.contains(&t) {
            *credited.entry(a).or_default() += 1;
        }
    }
    drop(q);

    let basic = Basic {
        tracks: rows.len() as i64,
        albums: album_tracks.len() as i64,
        artists: credited.len() as i64,
        album_artists: album_tracks
            .keys()
            .filter_map(|a| albums.get(a).and_then(|x| (!x.1).then_some(x.2).flatten()))
            .collect::<HashSet<_>>()
            .len() as i64,
        playlists: c.query_row("SELECT COUNT(*) FROM playlists", [], |r| r.get(0))?,
        duration_ms: rows.iter().map(|r| r.duration_ms).sum(),
        size: rows.iter().map(|r| r.size).sum(),
    };

    // Hygiene.
    let mut hygiene = Hygiene {
        no_artwork: group_by_album(&rows, |r| r.art.is_none()),
        no_year: group_by_album(&rows, |r| r.year.is_none()),
        no_track_no: group_by_album(&rows, |r| r.album.is_some() && r.track_no.is_none()),
        no_genre: group_by_album(&rows, |r| r.genre.is_none()),
        no_album: rows.iter().filter(|r| r.album.is_none()).map(|r| r.id).collect(),
        no_mbid: group_by_album(&rows, |r| r.mbid.is_none()),
        ..Default::default()
    };
    for (&a, ts) in &album_tracks {
        if let Some((t, w, h)) = ts.iter().filter_map(|r| r.art_size.map(|(w, h)| (r.id, w, h))).max_by_key(|x| x.1.min(x.2))
            && w.min(h) < SMALL_COVER
        {
            hygiene.low_res_covers.push(LowRes { album: a, track: t, width: w, height: h });
        }
        let compilation = albums.get(&a).is_some_and(|x| x.1);
        let mut years: BTreeMap<i32, Vec<i64>> = BTreeMap::new();
        for r in ts {
            if let Some(y) = r.release_year {
                years.entry(y).or_default().push(r.id);
            }
        }
        if !compilation && years.len() > 1 {
            let mut v: Vec<(i32, Vec<i64>)> = years.into_iter().collect();
            v.sort_by_key(|(y, t)| (std::cmp::Reverse(t.len()), *y));
            hygiene.mixed_years.push(MixedYears { album: a, years: v });
        }
    }
    hygiene.low_res_covers.sort_by_key(|l| l.width.min(l.height));
    hygiene.mixed_years.sort_by_key(|m| std::cmp::Reverse(m.years.len()));

    // Same album title in one folder, split over several albums.
    let mut by_folder: BTreeMap<(String, String), (String, HashSet<i64>)> = BTreeMap::new();
    for r in &rows {
        let (Some(a), Some((title, _, _))) = (r.album, r.album.and_then(|a| albums.get(&a))) else { continue };
        let folder = r.path.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
        if folder.is_empty() {
            continue;
        }
        by_folder.entry((folder, norm(title))).or_insert_with(|| (title.clone(), HashSet::new())).1.insert(a);
    }
    for ((folder, _), (title, set)) in by_folder {
        if set.len() > 1 {
            let mut albums: Vec<i64> = set.into_iter().collect();
            albums.sort_unstable();
            hygiene.split_albums.push(SplitAlbum { title, folder, albums });
        }
    }

    // Probable duplicates: same audio, or same artist + title within 2 s.
    let mut parent: Vec<usize> = (0..rows.len()).collect();
    fn find(p: &mut [usize], i: usize) -> usize {
        let mut i = i;
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let union = |p: &mut Vec<usize>, a: usize, b: usize| {
        let (ra, rb) = (find(p, a), find(p, b));
        if ra != rb {
            p[ra] = rb;
        }
    };
    let mut by_audio: HashMap<&str, usize> = HashMap::new();
    let mut by_name: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        if let Some(a) = r.audio_id.as_deref() {
            match by_audio.get(a) {
                Some(&j) => union(&mut parent, i, j),
                None => {
                    by_audio.insert(a, i);
                }
            }
        }
        let t = norm(&r.title);
        if !t.is_empty() {
            by_name.entry((norm(&r.artist), t)).or_default().push(i);
        }
    }
    for v in by_name.values() {
        for (x, &i) in v.iter().enumerate() {
            for &j in &v[x + 1..] {
                if (rows[i].duration_ms - rows[j].duration_ms).abs() <= COPY_MS {
                    union(&mut parent, i, j);
                }
            }
        }
    }
    let mut groups: HashMap<usize, Vec<i64>> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(r.id);
    }
    let mut dups: Vec<Vec<i64>> = groups.into_values().filter(|g| g.len() > 1).collect();
    for g in &mut dups {
        g.sort_unstable();
    }
    dups.sort();
    // Groups the user checked stay out while no other copy joins them.
    let dismissed: HashSet<(i64, i64)> = {
        let mut q = c.prepare("SELECT a, b FROM duplicate_dismissals")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
    };
    let (hidden, shown): (Vec<_>, Vec<_>) = dups.into_iter().partition(|g| pairs(g).all(|p| dismissed.contains(&p)));
    hygiene.duplicates = shown;
    hygiene.duplicates_dismissed = hidden.len();

    hygiene.vanished = crate::replace::gone(c, None)?;
    let mut q = c.prepare(
        "SELECT e.playlist_id, e.position, e.location FROM playlist_entries e
         LEFT JOIN tracks t ON t.id = e.track_id
         WHERE e.track_id IS NULL OR t.missing_since IS NOT NULL ORDER BY e.playlist_id, e.position",
    )?;
    hygiene.broken_entries = q
        .query_map([], |r| Ok(BrokenEntry { playlist: r.get(0)?, position: r.get(1)?, location: r.get(2)? }))?
        .collect::<Result<_, _>>()?;
    drop(q);

    // Audio quality.
    let lossless: Vec<&Row> = rows.iter().filter(|r| r.format.lossless).collect();
    let lossy: Vec<&Row> = rows.iter().filter(|r| !r.format.lossless).collect();
    let bucket = |b: i64| match b {
        ..=128 => 0,
        129..=191 => 1,
        192..=255 => 2,
        _ => 3,
    };
    let mut quality = Quality {
        lossless: share("Lossless".into(), &lossless),
        lossy: share("Lossy".into(), &lossy),
        codecs: shares(&rows, |r| Some(r.format.codec.clone()), |k| k.clone()),
        sample_rates: shares(&rows, |r| Some(r.format.sample_rate), |k| format!("{} kHz", khz(*k))),
        bit_depths: shares(&rows, |r| r.format.lossless.then_some(r.format.bit_depth).flatten(), |k| format!("{k}-bit")),
        bitrates: shares(&rows, |r| (!r.format.lossless).then(|| bucket(r.format.bitrate)), |k| {
            ["128 kbps or less", "129–191 kbps", "192–255 kbps", "256 kbps or more"][*k].to_string()
        }),
        mixed_albums: Vec::new(),
    };
    quality.bitrates.sort_by_key(|s| ["128 kbps or less", "129–191 kbps", "192–255 kbps", "256 kbps or more"].iter().position(|l| *l == s.label));
    for (&a, ts) in &album_tracks {
        let f: Vec<Format> = ts.iter().map(|r| r.format.clone()).collect();
        if let Some(m) = mixed_album(a, &f) {
            quality.mixed_albums.push(m);
        }
    }
    quality.mixed_albums.sort_by_key(|m| (m.kind, std::cmp::Reverse(m.sources.len()), std::cmp::Reverse(m.odd.len()), m.album));

    // Collection shape.
    let mut shape = Shape::default();
    let mut years: BTreeMap<i32, i64> = BTreeMap::new();
    let mut decades: BTreeMap<i32, Decade> = BTreeMap::new();
    let mut album_lengths: BTreeMap<i32, Vec<i64>> = BTreeMap::new();
    for ts in album_tracks.values() {
        let ms: i64 = ts.iter().map(|r| r.duration_ms).sum();
        if let Some(y) = ts.iter().filter_map(|r| r.year).min() {
            *years.entry(y).or_default() += 1;
            album_lengths.entry(y / 10 * 10).or_default().push(ms);
        }
    }
    shape.longest_album = album_tracks.iter().map(|(&a, ts)| (a, ts.iter().map(|r| r.duration_ms).sum::<i64>())).max_by_key(|x| x.1);
    shape.years = years.into_iter().collect();
    let year_of: HashMap<i64, i32> = rows.iter().filter_map(|r| r.year.map(|y| (r.id, y))).collect();
    for r in &rows {
        if let Some(y) = r.year {
            decades.entry(y / 10 * 10).or_insert_with(|| Decade { decade: y / 10 * 10, ..Default::default() }).owned += 1;
        }
    }
    let mut q = c.prepare("SELECT track_id, COUNT(*) FROM play_events WHERE counted = 1 GROUP BY track_id")?;
    for x in q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
        let (t, n) = x?;
        if let Some(&y) = year_of.get(&t) {
            decades.entry(y / 10 * 10).or_insert_with(|| Decade { decade: y / 10 * 10, ..Default::default() }).plays += n;
        }
    }
    drop(q);
    for (d, v) in album_lengths {
        if let Some(x) = decades.get_mut(&d) {
            x.album_avg_ms = v.iter().sum::<i64>() / v.len() as i64;
        }
    }
    shape.decades = decades.into_values().collect();
    for (&a, &n) in &credited {
        let b = match n {
            1 => 0,
            2..=4 => 1,
            5..=9 => 2,
            _ => 3,
        };
        shape.artist_sizes[b] += 1;
        if n >= 10 {
            shape.big_artists.push((a, n));
        }
    }
    shape.big_artists.sort_by_key(|&(a, n)| (std::cmp::Reverse(n), a));
    let mut by_len: Vec<&Row> = rows.iter().filter(|r| r.duration_ms > 0).collect();
    by_len.sort_by_key(|r| (r.duration_ms, r.id));
    shape.shortest = by_len.iter().take(5).map(|r| r.id).collect();
    shape.longest = by_len.iter().rev().take(5).map(|r| r.id).collect();

    // Listening: when, and whom (one pass over the plays).
    let mut listening = Listening::default();
    (listening.events, listening.skips) = c.query_row(
        "SELECT COUNT(*), COALESCE(SUM(skipped), 0) FROM play_events WHERE end_reason != 'imported'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let since = now_ms() - 30 * 86_400_000;
    let mut clock = LocalClock::default();
    let mut q = c.prepare("SELECT track_id, started_at FROM play_events WHERE counted = 1")?;
    let mut all: HashMap<i64, i64> = HashMap::new();
    let mut recent: HashMap<i64, i64> = HashMap::new();
    for x in q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
        let (t, at) = x?;
        let (hour, weekday) = clock.hour_and_weekday(at);
        listening.by_hour[hour] += 1;
        listening.by_weekday[weekday] += 1;
        listening.plays += 1;
        if let Some(&a) = primary.get(&t) {
            *all.entry(a).or_default() += 1;
            if at >= since {
                *recent.entry(a).or_default() += 1;
            }
        }
    }
    drop(q);
    let top = |m: HashMap<i64, i64>| {
        let mut v: Vec<(i64, i64)> = m.into_iter().collect();
        v.sort_by_key(|&(a, n)| (std::cmp::Reverse(n), a));
        v.truncate(10);
        v
    };
    listening.top_all = top(all);
    listening.top_30d = top(recent);

    let replace_suggestions = crate::Library::replacement_suggestions(c)?;
    let replaced = crate::Library::recent_replacements(c, 200)?;
    Ok(Insights { basic, hygiene, quality, shape, listening, replace_suggestions, replaced })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_hours_and_weekdays_match_sqlites() {
        // Every 37 minutes over three years (daylight saving changes included), in this
        // computer's time zone: what SQLite's localtime says. (Checked with TZ set to zones
        // with daylight saving, and half an hour or 45 minutes off UTC.)
        let c = Connection::open_in_memory().unwrap();
        let mut clock = LocalClock::default();
        let start = 1_700_000_000_000i64;
        for k in 0..(3 * 365 * 24 * 60 / 37) {
            let at = start + k * 37 * 60_000 + 12_345;
            let (h, w): (i64, i64) = c
                .query_row(
                    "SELECT CAST(strftime('%H', ?1 / 1000, 'unixepoch', 'localtime') AS INTEGER),
                            CAST(strftime('%w', ?1 / 1000, 'unixepoch', 'localtime') AS INTEGER)",
                    [at],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(clock.hour_and_weekday(at), (h as usize, ((w + 6) % 7) as usize), "at {at}");
        }
    }

    fn f(id: i64, codec: &str, lossless: bool, rate: i64, bits: Option<i64>, kbps: i64) -> Format {
        Format { id, codec: codec.into(), lossless, sample_rate: rate, bit_depth: bits, bitrate: kbps }
    }

    #[test]
    fn one_source_is_not_mixed() {
        // A VBR rip: bitrates spread, but no gap over 25 %.
        let v: Vec<Format> = [201, 215, 232, 245, 262, 290].iter().enumerate().map(|(i, &b)| f(i as i64, "MP3", false, 44_100, None, b)).collect();
        assert!(mixed_album(1, &v).is_none());
        let v = vec![f(1, "FLAC", true, 44_100, Some(16), 900), f(2, "FLAC", true, 44_100, Some(16), 700)];
        assert!(mixed_album(1, &v).is_none());
        assert!(mixed_album(1, &v[..1]).is_none());
    }

    #[test]
    fn the_cd_the_single_and_the_old_mp3() {
        let v = vec![
            f(1, "FLAC", true, 44_100, Some(16), 900),
            f(2, "FLAC", true, 44_100, Some(16), 800),
            f(3, "FLAC", true, 44_100, Some(16), 850),
            f(4, "AAC", false, 44_100, None, 256),
            f(5, "MP3", false, 44_100, None, 128),
        ];
        let m = mixed_album(7, &v).unwrap();
        assert_eq!(m.kind, Mix::LosslessAndLossy);
        assert_eq!(m.sources.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["FLAC 16/44.1", "AAC 256", "MP3 128"]);
        assert_eq!(m.odd, [4, 5]);
    }

    #[test]
    fn bitrates_and_formats() {
        // 128 next to 320: a bitrate mix; the main source is the bigger one.
        let v = vec![f(1, "MP3", false, 44_100, None, 128), f(2, "MP3", false, 44_100, None, 128), f(3, "MP3", false, 44_100, None, 320)];
        let m = mixed_album(1, &v).unwrap();
        assert_eq!(m.kind, Mix::Bitrates);
        assert_eq!(m.sources[0].label, "MP3 128");
        assert_eq!(m.odd, [3]);
        // MP3 320 and AAC 320: similar quality, different sources.
        let v = vec![f(1, "MP3", false, 44_100, None, 320), f(2, "AAC", false, 48_000, None, 317)];
        let m = mixed_album(1, &v).unwrap();
        assert_eq!(m.kind, Mix::Formats);
        // On a tie, the better source counts as the main one.
        assert_eq!(m.sources[0].label, "MP3 320");
        assert_eq!(m.sources[1].label, "AAC 317 · 48 kHz");
        // A VBR range shows as one.
        let v = vec![f(1, "AAC", false, 44_100, None, 248), f(2, "AAC", false, 44_100, None, 304), f(3, "MP3", false, 48_000, None, 265)];
        let m = mixed_album(1, &v).unwrap();
        assert_eq!(m.sources[0].label, "AAC 248–304");
    }
}
