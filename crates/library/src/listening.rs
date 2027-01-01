//! What you listened to, over the last 30 days, the last 12 months, a calendar year or all time:
//! plays, time, the top artists and songs, and when. Everything is counted from `play_events`
//! in one pass, for every range at once.
//!
//! Ranking is by counted plays; ties go to the one heard for longer. Copies of a song (on a
//! single, its album, a best-of) count as one song. Plays of files that are gone still count.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;

use crate::insights::{group_copies, pairs, Copy};

/// How many artists and songs a ranking keeps.
pub const TOP: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Range {
    /// Today and the 29 days before it.
    Days30,
    /// The 12 months up to today, whatever calendar years they touch.
    Months12,
    #[default]
    All,
    /// A calendar year.
    Year(i32),
}

impl Range {
    /// From when to when (unix ms, the end left out), in this computer's time zone.
    pub fn bounds(self, now_ms: i64) -> (i64, i64) {
        let (y, m, d) = local_date(now_ms);
        match self {
            Range::Days30 => (midnight(y, m, d - 29), i64::MAX),
            // The day after this date last year. 29 February has no such date: 28 February's.
            Range::Months12 => (midnight(y - 1, m, if (m, d) == (2, 29) { 28 } else { d } + 1), i64::MAX),
            Range::All => (i64::MIN, i64::MAX),
            Range::Year(y) => (midnight(y, 1, 1), midnight(y + 1, 1, 1)),
        }
    }
}

/// The year to look back on, in December and January ("Your 2026"); none in other months.
pub fn recap_year(now_ms: i64) -> Option<i32> {
    match local_date(now_ms) {
        (y, 12, _) => Some(y),
        (y, 1, _) => Some(y - 1),
        _ => None,
    }
}

/// The ranges to choose from now.
pub fn offered(now_ms: i64) -> Vec<Range> {
    [Some(Range::Days30), Some(Range::Months12), recap_year(now_ms).map(Range::Year), Some(Range::All)].into_iter().flatten().collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopArtist {
    pub id: i64,
    pub name: String,
    pub plays: i64,
    /// Time heard.
    pub ms: i64,
    /// A track of the album of theirs played most, for its cover (a file that is there).
    pub cover: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopSong {
    /// The copy played most among those whose file is there (or of all, when none is).
    pub track: i64,
    /// Its file is there.
    pub present: bool,
    /// Its cover in the artwork cache (the only one left when the file is gone).
    pub art: Option<String>,
    pub title: String,
    /// The main artist.
    pub artist: String,
    pub plays: i64,
    pub ms: i64,
}

#[derive(Debug, Default, Clone)]
pub struct Listening {
    pub range: Range,
    /// The first and last counted play of the range (unix ms).
    pub first: Option<i64>,
    pub last: Option<i64>,
    /// Counted plays, and how many of them were imported.
    pub plays: i64,
    pub imported: i64,
    /// Time heard, plays that don't count included (an imported play counts as the whole track).
    pub ms: i64,
    /// Different songs and artists, by counted plays.
    pub songs: i64,
    pub artists: i64,
    /// Artists never played before the range. None when the history before it is shorter than the
    /// range itself: nearly everyone would look new.
    pub new_artists: Option<i64>,
    /// The genre played most, and its plays.
    pub genre: Option<(String, i64)>,
    /// The day with the most plays (a time in it, unix ms), and its plays.
    pub best_day: Option<(i64, i64)>,
    /// The longest run of days in a row with a play.
    pub streak: i64,
    /// Counted plays by local hour.
    pub by_hour: [i64; 24],
    /// Counted plays by weekday, Monday first.
    pub by_weekday: [i64; 7],
    /// Playbacks recorded by Vinile (imported history has no skips), and how many were skips.
    pub events: i64,
    pub skips: i64,
    pub top_artists: Vec<TopArtist>,
    pub top_songs: Vec<TopSong>,
}

impl Listening {
    pub fn skip_rate(&self) -> Option<f64> {
        (self.events > 0).then(|| self.skips as f64 / self.events as f64)
    }
}

/// The listening of each range asked for.
#[derive(Debug, Default, Clone)]
pub struct Stats(pub Vec<Listening>);

impl Stats {
    pub fn get(&self, r: Range) -> Option<&Listening> {
        self.0.iter().find(|l| l.range == r)
    }

    /// Counted plays of all time.
    pub fn plays(&self) -> i64 {
        self.get(Range::All).map_or(0, |l| l.plays)
    }
}

struct Played {
    id: i64,
    audio: Option<String>,
    artist: String,
    title: String,
    duration_ms: i64,
    genre: Option<i64>,
    album: Option<i64>,
    art: Option<String>,
    present: bool,
    /// The main artist.
    primary: Option<i64>,
}

/// What is added up per range while going through the plays.
struct Tally {
    from: i64,
    to: i64,
    out: Listening,
    /// Per track: counted plays, time heard.
    tracks: Vec<(i64, i64)>,
    /// Per local day: counted plays, time heard in them, a time in that day.
    days: HashMap<i64, (i64, i64, i64)>,
}

/// Count the plays of these ranges.
pub fn compute(c: &Connection, now_ms: i64, ranges: &[Range]) -> anyhow::Result<Stats> {
    let mut q = c.prepare(
        "SELECT t.id, t.audio_id, t.artist_display, t.title, t.duration_ms, t.genre_id, t.album_id,
                t.art_hash, t.missing_since IS NULL, a.artist_id
         FROM tracks t LEFT JOIN track_artists a ON a.track_id = t.id AND a.position = 0
         WHERE EXISTS (SELECT 1 FROM play_events p WHERE p.track_id = t.id)",
    )?;
    let tracks: Vec<Played> = q
        .query_map([], |r| {
            Ok(Played {
                id: r.get(0)?,
                audio: r.get(1)?,
                artist: r.get(2)?,
                title: r.get(3)?,
                duration_ms: r.get(4)?,
                genre: r.get(5)?,
                album: r.get(6)?,
                art: r.get(7)?,
                present: r.get(8)?,
                primary: r.get(9)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    drop(q);
    let index: HashMap<i64, usize> = tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();

    let mut tallies: Vec<Tally> = ranges
        .iter()
        .map(|&range| {
            let (from, to) = range.bounds(now_ms);
            Tally { from, to, out: Listening { range, ..Default::default() }, tracks: vec![(0, 0); tracks.len()], days: HashMap::new() }
        })
        .collect();
    // Each artist's first counted play, and the first of all.
    let mut first_heard: HashMap<i64, i64> = HashMap::new();
    let mut first_play = i64::MAX;
    let mut clock = LocalClock::default();
    let mut q = c.prepare("SELECT track_id, started_at, ms_played, counted, skipped, end_reason = 'imported' FROM play_events")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let (track, at, ms): (i64, i64, i64) = (r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?.max(0));
        let (counted, skipped, imported): (bool, bool, bool) = (r.get(3)?, r.get(4)?, r.get(5)?);
        let Some(&t) = index.get(&track) else { continue };
        if counted {
            first_play = first_play.min(at);
            if let Some(a) = tracks[t].primary {
                first_heard.entry(a).and_modify(|x| *x = at.min(*x)).or_insert(at);
            }
        }
        let when = counted.then(|| clock.at(at));
        for y in tallies.iter_mut().filter(|y| at >= y.from && at < y.to) {
            let o = &mut y.out;
            o.ms += ms;
            y.tracks[t].1 += ms;
            if !imported {
                o.events += 1;
                o.skips += skipped as i64;
            }
            let Some((day, hour, weekday)) = when else { continue };
            o.plays += 1;
            o.imported += imported as i64;
            o.by_hour[hour] += 1;
            o.by_weekday[weekday] += 1;
            o.first = Some(o.first.map_or(at, |x| x.min(at)));
            o.last = Some(o.last.map_or(at, |x| x.max(at)));
            y.tracks[t].0 += 1;
            let d = y.days.entry(day).or_insert((0, 0, at));
            d.0 += 1;
            d.1 += ms;
        }
    }
    drop(rows);
    drop(q);

    // Which tracks are the same song. Two that only share artist, title and length are not when
    // the user has dismissed them as duplicates; the same audio always is.
    let apart: HashSet<(i64, i64)> = {
        let mut q = c.prepare("SELECT a, b FROM duplicate_dismissals")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
    };
    let copies: Vec<Copy> = tracks.iter().map(|t| Copy { audio: t.audio.as_deref(), artist: &t.artist, title: &t.title, ms: t.duration_ms }).collect();
    let song_of = group_copies(&copies, |a, b| !apart.is_empty() && pairs(&[tracks[a].id, tracks[b].id]).all(|p| apart.contains(&p)));

    let mut out = Vec::new();
    for y in tallies {
        let Tally { from, to, out: mut o, tracks: sums, days, .. } = y;
        // (plays, time, the tracks played) per song and per artist; plays per genre.
        let mut songs: HashMap<usize, (i64, i64, Vec<usize>)> = HashMap::new();
        let mut artists: HashMap<i64, (i64, i64, Vec<usize>)> = HashMap::new();
        let mut genres: HashMap<i64, (i64, i64)> = HashMap::new();
        for (t, &(plays, ms)) in sums.iter().enumerate().filter(|(_, s)| **s != (0, 0)) {
            let add = |e: &mut (i64, i64, Vec<usize>)| {
                e.0 += plays;
                e.1 += ms;
                e.2.push(t);
            };
            add(songs.entry(song_of[t]).or_default());
            if let Some(a) = tracks[t].primary {
                add(artists.entry(a).or_default());
            }
            if let Some(g) = tracks[t].genre {
                let e = genres.entry(g).or_default();
                e.0 += plays;
                e.1 += ms;
            }
        }
        songs.retain(|_, s| s.0 > 0);
        artists.retain(|_, a| a.0 > 0);
        o.songs = songs.len() as i64;
        o.artists = artists.len() as i64;
        let span = to.min(now_ms).saturating_sub(from);
        o.new_artists = (first_play < from.saturating_sub(span)).then(|| artists.keys().filter(|a| first_heard.get(a).is_some_and(|&at| at >= from)).count() as i64);

        let name = |table: &str, id: i64| c.query_row(&format!("SELECT name FROM {table} WHERE id = ?1"), [id], |r| r.get::<_, String>(0));
        if let Some((&g, &(plays, _))) = genres.iter().filter(|(_, n)| n.0 > 0).max_by_key(|(id, n)| (**n, std::cmp::Reverse(**id))) {
            o.genre = Some((name("genres", g)?, plays));
        }
        for (id, plays, ms, mine) in ranked(artists) {
            let mut albums: HashMap<Option<i64>, (i64, i64)> = HashMap::new();
            for &t in &mine {
                let e = albums.entry(tracks[t].album).or_default();
                *e = (e.0 + sums[t].0, e.1 + sums[t].1);
            }
            let cover = mine
                .iter()
                .filter(|&&t| tracks[t].present && tracks[t].art.is_some())
                // The album played most, then its track played most.
                .max_by_key(|&&t| (albums[&tracks[t].album], sums[t], std::cmp::Reverse(tracks[t].id)))
                .map(|&t| tracks[t].id);
            o.top_artists.push(TopArtist { id, name: name("artists", id)?, plays, ms, cover });
        }
        for (_, plays, ms, mine) in ranked(songs) {
            let Some(&t) = mine.iter().max_by_key(|&&t| (tracks[t].present, sums[t], std::cmp::Reverse(tracks[t].id))) else { continue };
            let t = &tracks[t];
            let artist = t.primary.map(|a| name("artists", a)).transpose()?.unwrap_or_else(|| t.artist.clone());
            o.top_songs.push(TopSong { track: t.id, present: t.present, art: t.art.clone(), title: t.title.clone(), artist, plays, ms });
        }

        o.best_day = days.iter().max_by_key(|(day, d)| (d.0, d.1, std::cmp::Reverse(**day))).map(|(_, d)| (d.2, d.0));
        o.streak = days.keys().filter(|d| !days.contains_key(&(**d - 1))).map(|d| (*d..).take_while(|x| days.contains_key(x)).count() as i64).max().unwrap_or(0);
        out.push(o);
    }
    Ok(Stats(out))
}

/// The first [`TOP`] by plays, then time heard, then (to be the same every time) their key.
fn ranked<K: Ord + std::marker::Copy>(m: HashMap<K, (i64, i64, Vec<usize>)>) -> Vec<(K, i64, i64, Vec<usize>)> {
    let mut v: Vec<(K, i64, i64, Vec<usize>)> = m.into_iter().map(|(k, (plays, ms, t))| (k, plays, ms, t)).collect();
    v.sort_by_key(|x| (std::cmp::Reverse((x.1, x.2)), x.0));
    v.truncate(TOP);
    v
}

/// Whether a range has at least this many counted plays (quick: the events are indexed by time).
pub fn has_plays(c: &Connection, now_ms: i64, r: Range, at_least: i64) -> anyhow::Result<bool> {
    let (from, to) = r.bounds(now_ms);
    let n: i64 = c.query_row(
        "SELECT COUNT(*) FROM (SELECT 1 FROM play_events WHERE started_at >= ?1 AND started_at < ?2 AND counted = 1 LIMIT ?3)",
        [from, to, at_least],
        |r| r.get(0),
    )?;
    Ok(n >= at_least)
}

// ------------------------------------------------------------------------------- local time

/// The local day (a running number), hour (0–23) and weekday (0 = Monday) of a time, in this
/// computer's time zone. The zone's offset is looked up per hour of UTC, not for each play:
/// SQLite's `strftime(…, 'localtime')` over 120,000 plays took 110 ms, more than the rest of
/// Insights.
#[derive(Default)]
struct LocalClock {
    offsets: HashMap<i64, i64>,
}

impl LocalClock {
    fn at(&mut self, ms: i64) -> (i64, usize, usize) {
        let s = ms.div_euclid(1000);
        let hour_start = s.div_euclid(3600) * 3600;
        let (a, b) = (self.offset_at(hour_start), self.offset_at(hour_start + 3600));
        // The same at both ends: the hour's offset. Otherwise the clocks change in this hour
        // (in the middle of it, in zones half an hour off UTC): this very time's.
        let local = s + if a == b { a } else { local_time(s).tm_gmtoff };
        let day = local.div_euclid(86_400);
        // 1970-01-01 was a Thursday (3, counting from Monday).
        (day, local.rem_euclid(86_400) as usize / 3600, (day + 3).rem_euclid(7) as usize)
    }

    fn offset_at(&mut self, s: i64) -> i64 {
        *self.offsets.entry(s).or_insert_with(|| local_time(s).tm_gmtoff)
    }
}

/// A time in this computer's time zone, daylight saving included (`tm_gmtoff`: seconds east).
fn local_time(at_s: i64) -> libc::tm {
    let t = at_s as libc::time_t;
    // SAFETY: localtime_r only writes the `tm` it is given (left at zero, UTC, when it fails).
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    tm
}

/// The local date: year, month (1–12), day.
fn local_date(ms: i64) -> (i32, i32, i32) {
    let tm = local_time(ms.div_euclid(1000));
    (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

/// When a local day begins (unix ms). Days outside the month carry over (0 is the last day of
/// the month before).
fn midnight(year: i32, month: i32, day: i32) -> i64 {
    let at = |hour: i32| {
        // SAFETY: mktime only reads and normalises the `tm` it is given.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_isdst) = (year - 1900, month - 1, day, hour, -1);
        unsafe { libc::mktime(&mut tm) as i64 }
    };
    // Noon is always there; midnight isn't where the clocks go forward at 0:00 (the day then
    // begins at 1:00, and mktime may answer with 23:00 the day before).
    let (zero, noon) = (at(0), at(12));
    let same_day = |s: i64| local_time(s).tm_yday == local_time(noon).tm_yday;
    let start = if same_day(zero) { zero } else { zero + 3600 };
    start * 1000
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
            let (h, w, day): (i64, i64, i64) = c
                .query_row(
                    "SELECT CAST(strftime('%H', ?1 / 1000, 'unixepoch', 'localtime') AS INTEGER),
                            CAST(strftime('%w', ?1 / 1000, 'unixepoch', 'localtime') AS INTEGER),
                            CAST(julianday(date(?1 / 1000, 'unixepoch', 'localtime')) - 2440587.5 AS INTEGER)",
                    [at],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(clock.at(at), (day, h as usize, ((w + 6) % 7) as usize), "at {at}");
        }
    }

    /// Local noon on a date.
    fn noon(y: i32, m: i32, d: i32) -> i64 {
        midnight(y, m, d) + 12 * 3_600_000
    }

    #[test]
    fn ranges_begin_at_local_midnight() {
        let start = |r: Range, now| local_date(r.bounds(now).0);
        for d in 0..1100 {
            // Each day begins on its own date, and a moment earlier is the day before.
            let m = midnight(2025, 1, 1 + d);
            assert_ne!(local_date(m), local_date(m - 1000), "day {d}");
            assert!(m > midnight(2025, 1, d), "day {d}");
        }
        assert_eq!(start(Range::Days30, noon(2026, 12, 31)), (2026, 12, 2));
        assert_eq!(start(Range::Days30, noon(2026, 3, 1)), (2026, 1, 31));
        // The last 12 months: over two calendar years, and exactly one at its end.
        assert_eq!(start(Range::Months12, noon(2027, 3, 15)), (2026, 3, 16));
        assert_eq!(start(Range::Months12, noon(2026, 12, 31)), (2026, 1, 1));
        assert_eq!(start(Range::Months12, noon(2028, 2, 29)), (2027, 3, 1));
        assert_eq!(start(Range::Months12, noon(2029, 2, 28)), (2028, 2, 29));
        let (a, b) = Range::Year(2026).bounds(noon(2027, 1, 5));
        assert_eq!((local_date(a), local_date(b), local_date(b - 1)), ((2026, 1, 1), (2027, 1, 1), (2026, 12, 31)));
    }

    #[test]
    fn the_year_is_offered_around_new_year_only() {
        assert_eq!(recap_year(noon(2026, 12, 1)), Some(2026));
        assert_eq!(recap_year(noon(2026, 12, 31)), Some(2026));
        assert_eq!(recap_year(noon(2027, 1, 31)), Some(2026));
        for m in 2..=11 {
            assert_eq!(recap_year(noon(2027, m, 15)), None, "month {m}");
        }
        assert_eq!(offered(noon(2027, 6, 1)), [Range::Days30, Range::Months12, Range::All]);
        assert_eq!(offered(noon(2027, 1, 1)), [Range::Days30, Range::Months12, Range::Year(2026), Range::All]);
    }

    /// Artists 1–3; tracks as (id, artist, title, length, audio, missing).
    fn library(tracks: &[(i64, i64, &str, i64, &str, bool)]) -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE tracks(id INTEGER PRIMARY KEY, audio_id, artist_display, title, duration_ms, genre_id, album_id, art_hash, missing_since);
             CREATE TABLE track_artists(track_id, position, artist_id);
             CREATE TABLE artists(id INTEGER PRIMARY KEY, name);
             CREATE TABLE genres(id INTEGER PRIMARY KEY, name);
             CREATE TABLE duplicate_dismissals(a, b, at);
             CREATE TABLE play_events(track_id, started_at, ms_played, counted, skipped, end_reason);
             INSERT INTO artists VALUES (1, 'One'), (2, 'Two'), (3, 'Three');
             INSERT INTO genres VALUES (1, 'Rock'), (2, 'Jazz');",
        )
        .unwrap();
        for (id, artist, title, ms, audio, missing) in tracks {
            c.execute(
                "INSERT INTO tracks SELECT ?1, ?5, name, ?3, ?4, CASE ?2 WHEN 1 THEN 1 ELSE 2 END, ?1 * 10, 'h', CASE WHEN ?6 THEN 1 END FROM artists WHERE id = ?2",
                rusqlite::params![id, artist, title, ms, audio, missing],
            )
            .unwrap();
            c.execute("INSERT INTO track_artists VALUES (?1, 0, ?2), (?1, 1, 3)", [id, artist]).unwrap();
        }
        c
    }

    fn play(c: &Connection, track: i64, at: i64, ms: i64) {
        c.execute("INSERT INTO play_events VALUES (?1, ?2, ?3, 1, 0, 'finished')", [track, at, ms]).unwrap();
    }

    #[test]
    fn each_range_counts_its_own_plays() {
        let now = noon(2027, 1, 10);
        let c = library(&[(1, 1, "A", 200_000, "a", false), (2, 2, "B", 200_000, "b", false)]);
        for (track, at) in [
            (1, noon(2024, 5, 5)),  // all time only
            (1, noon(2026, 1, 10)), // last year's date: 2026, not the last 12 months
            (1, noon(2026, 1, 11)),
            (2, noon(2026, 12, 11)), // 30 days before: not in the last 30
            (2, noon(2026, 12, 12)),
            (2, noon(2027, 1, 10)),
        ] {
            play(&c, track, at, 100_000);
        }
        // A skip, and an imported play.
        c.execute("INSERT INTO play_events VALUES (1, ?1, 5000, 0, 1, 'next'), (1, ?1, 200000, 1, 0, 'imported')", [noon(2027, 1, 9)]).unwrap();
        let s = compute(&c, now, &offered(now)).unwrap();
        let of = |r| s.get(r).unwrap();
        assert_eq!(s.0.iter().map(|l| l.plays).collect::<Vec<_>>(), [3, 5, 4, 7]);
        assert_eq!(s.plays(), 7);
        let m = of(Range::Days30);
        assert_eq!((m.ms, m.events, m.skips, m.imported), (405_000, 3, 1, 1));
        assert_eq!(m.skip_rate(), Some(1.0 / 3.0));
        assert_eq!((m.songs, m.artists, m.new_artists), (2, 2, Some(0)), "Two was first heard the day before");
        assert_eq!(of(Range::Year(2026)).new_artists, Some(1));
        assert_eq!(of(Range::All).new_artists, None, "nothing came before all time");
        assert_eq!(m.streak, 2, "9 and 10 January");
        assert_eq!(of(Range::All).by_hour[12], 7);
        assert_eq!(of(Range::All).genre, Some(("Rock".into(), 4)));
        assert_eq!(m.genre.as_ref().map(|g| g.0.as_str()), Some("Jazz"));
        // With a history that begins in 2026, nobody is "new" in 2026 or in the last 12 months.
        c.execute("DELETE FROM play_events WHERE started_at < ?1", [noon(2026, 1, 1)]).unwrap();
        let s = compute(&c, now, &offered(now)).unwrap();
        assert_eq!(s.0.iter().map(|l| l.new_artists).collect::<Vec<_>>(), [Some(0), None, None, None]);
        assert!(has_plays(&c, now, Range::Year(2026), 4).unwrap());
        assert!(!has_plays(&c, now, Range::Year(2026), 5).unwrap());
    }

    #[test]
    fn ties_go_to_the_one_heard_longer() {
        let now = noon(2026, 6, 1);
        let c = library(&[(1, 1, "A", 200_000, "a", false), (2, 2, "B", 200_000, "b", false)]);
        play(&c, 1, now, 100_000);
        play(&c, 2, now, 150_000);
        let l = &compute(&c, now, &[Range::All]).unwrap().0[0];
        assert_eq!(l.top_songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["B", "A"]);
        assert_eq!(l.top_artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Two", "One"]);
        assert_eq!(l.best_day.map(|d| d.1), Some(2));
    }

    #[test]
    fn copies_count_as_one_song() {
        let now = noon(2026, 6, 1);
        // 1 and 2: same artist and title within 2 s; 3: another length (a live take); 4 and 5:
        // the same audio under other tags, 5 gone.
        let c = library(&[
            (1, 1, "Song", 200_000, "a", false),
            (2, 1, "song", 201_500, "b", false),
            (3, 1, "Song", 260_000, "c", false),
            (4, 2, "Same", 180_000, "d", false),
            (5, 2, "Same (Remaster)", 180_000, "d", true),
        ]);
        for (t, n) in [(1, 1), (2, 2), (3, 2), (4, 1), (5, 3)] {
            for k in 0..n {
                play(&c, t, now - k * 1000, 90_000);
            }
        }
        let songs = |c: &Connection| compute(c, now, &[Range::All]).unwrap().0[0].top_songs.iter().map(|s| (s.track, s.plays, s.present)).collect::<Vec<_>>();
        // The copy shown is one whose file is there, the one played most.
        assert_eq!(songs(&c), [(4, 4, true), (2, 3, true), (3, 2, true)]);
        // Dismissed as duplicates: the lookalikes part, the same audio doesn't.
        c.execute_batch("INSERT INTO duplicate_dismissals VALUES (1, 2, 0), (4, 5, 0)").unwrap();
        assert_eq!(songs(&c), [(4, 4, true), (2, 2, true), (3, 2, true), (1, 1, true)]);
    }

    #[test]
    fn a_song_whose_file_is_gone_still_counts() {
        let now = noon(2026, 6, 1);
        let c = library(&[(1, 1, "Gone", 200_000, "a", true), (2, 1, "Here", 200_000, "b", false)]);
        play(&c, 1, now, 100_000);
        play(&c, 1, now - 1000, 100_000);
        play(&c, 2, now, 100_000);
        let l = &compute(&c, now, &[Range::All]).unwrap().0[0];
        assert_eq!((l.top_songs[0].title.as_str(), l.top_songs[0].present, l.top_songs[0].plays), ("Gone", false, 2));
        let a = &l.top_artists[0];
        assert_eq!((a.plays, a.cover), (3, Some(2)), "the cover comes from a file that is there");
    }

    #[test]
    fn nothing_played_is_all_zero() {
        let l = &compute(&library(&[]), noon(2026, 6, 1), &[Range::Months12]).unwrap().0[0];
        assert_eq!((l.plays, l.ms, l.songs, l.streak, l.best_day, l.skip_rate()), (0, 0, 0, 0, None, None));
        assert!(l.top_artists.is_empty() && l.top_songs.is_empty() && l.genre.is_none());
    }
}
