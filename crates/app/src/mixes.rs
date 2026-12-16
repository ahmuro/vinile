//! Generated playlists (docs/design.md, Home and generated playlists): Discovery, daily mixes, forgotten favourites, moods, genre
//! and decade mixes, your top tracks and recently added.
//!
//! Each mix is made for its period (a day, or a week for Discovery unless set to daily) and
//! kept in the database, so it stays the same through restarts and the next period draws a
//! new one. Mixes that follow play counts or the date added (top tracks, recently added) are
//! made fresh whenever the library changes. Every draw keeps artist and album caps and one
//! version of each song, and with analysis the tracks are put in flow order.
//!
//! What you play shapes the draws: each counted play adds to a track's familiarity, halving
//! every 120 days, and a like counts as three plays.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use vinile_analysis::Mood;
use vinile_library::Library;
use vinile_library::mixes::StoredMix;
use vinile_radio::mix::{self, Candidate, Caps, Picker};
use vinile_radio::{Rng, Weights};

use crate::analysis::Sound;
use crate::app::App;
use crate::art::Art;
use crate::store::Store;

/// When a mix is made again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotation {
    Daily,
    Weekly,
    /// Follows the library (play counts, new files).
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixKind {
    Discovery,
    /// The n-th sound of what you listen to (1-based).
    Daily(usize),
    Forgotten,
    Mood(Mood),
    /// Library genre id.
    Genre(i64),
    /// First year of the decade.
    Decade(i32),
    TopAll,
    TopMonth,
    Recent,
}

/// The moods with a mix, and their names here ("aggressive" reads as "energetic").
pub const MOODS: [(Mood, &str); 7] = [
    (Mood::Happy, "Happy"),
    (Mood::Sad, "Sad"),
    (Mood::Relaxed, "Relaxed"),
    (Mood::Aggressive, "Energetic"),
    (Mood::Danceable, "Danceable"),
    (Mood::Acoustic, "Acoustic"),
    (Mood::Electronic, "Electronic"),
];

pub fn mood_name(m: Mood) -> &'static str {
    MOODS.iter().find(|x| x.0 == m).map(|x| x.1).unwrap_or(m.name())
}

impl MixKind {
    /// The small line above the title on its cover and page.
    pub fn label(self) -> &'static str {
        match self {
            MixKind::Discovery => "DISCOVERY",
            MixKind::Daily(_) => "DAILY MIX",
            MixKind::Forgotten => "FORGOTTEN FAVOURITES",
            MixKind::Mood(_) => "MOOD",
            MixKind::Genre(_) => "GENRE MIX",
            MixKind::Decade(_) => "DECADE",
            MixKind::TopAll | MixKind::TopMonth => "YOUR TOP TRACKS",
            MixKind::Recent => "RECENTLY ADDED",
        }
    }

    /// The colour of its cover (a CSS class), or `None` for the colours of its artwork.
    pub fn hue(self) -> Option<&'static str> {
        Some(match self {
            MixKind::Discovery => "sn-mix-discovery",
            MixKind::Daily(_) | MixKind::Genre(_) => return None,
            MixKind::Forgotten => "sn-mix-forgotten",
            MixKind::Mood(Mood::Happy) => "sn-mix-happy",
            MixKind::Mood(Mood::Sad) => "sn-mix-sad",
            MixKind::Mood(Mood::Relaxed) => "sn-mix-relaxed",
            MixKind::Mood(Mood::Aggressive | Mood::Party) => "sn-mix-energetic",
            MixKind::Mood(Mood::Danceable) => "sn-mix-danceable",
            MixKind::Mood(Mood::Acoustic) => "sn-mix-acoustic",
            MixKind::Mood(Mood::Electronic) => "sn-mix-electronic",
            MixKind::Decade(y) => match y {
                ..=1969 => "sn-mix-d60",
                1970..=1979 => "sn-mix-d70",
                1980..=1989 => "sn-mix-d80",
                1990..=1999 => "sn-mix-d90",
                2000..=2009 => "sn-mix-d00",
                2010..=2019 => "sn-mix-d10",
                _ => "sn-mix-d20",
            },
            MixKind::TopAll | MixKind::TopMonth => "sn-mix-top",
            MixKind::Recent => "sn-mix-recent",
        })
    }
}

pub struct Mix {
    /// "discovery", "daily:1", "mood:happy", "genre:12", "decade:1990", "top:all"…
    pub id: String,
    pub kind: MixKind,
    pub title: String,
    /// Who is in it ("Big Thief, Adrianne Lenker, Mabe Fratti and more").
    pub subtitle: String,
    /// What it is, for its page.
    pub about: String,
    pub tracks: Vec<usize>,
    pub rotation: Rotation,
    /// Up to four different covers, in play order.
    pub art: Vec<Art>,
}

impl Mix {
    pub fn context(&self) -> String {
        format!("mix:{}", self.id)
    }

    /// The big text on its cover.
    pub fn cover_text(&self) -> String {
        match self.kind {
            MixKind::Daily(n) => format!("Daily Mix {n}"),
            // Its label already says "genre mix".
            MixKind::Genre(_) => self.title.strip_suffix(" Mix").unwrap_or(&self.title).to_string(),
            _ => self.title.clone(),
        }
    }

    /// "New every day", "New every Monday", "Follows your library".
    pub fn renewal(&self) -> &'static str {
        match self.rotation {
            Rotation::Daily => "New every day",
            Rotation::Weekly => "New every Monday",
            Rotation::Live => "Follows your library",
        }
    }
}

/// What a mix's Radio button starts: the mood or genre it comes from, else its tracks.
pub fn radio_seed(store: &Store, m: &Mix) -> crate::radio::Seed {
    use crate::radio::Seed;
    match m.kind {
        MixKind::Mood(mood) => Seed::Mood(mood),
        MixKind::Genre(g) => Seed::Genre(g),
        _ => Seed::Tracks(m.tracks.iter().take(50).map(|&t| store.tracks[t].id).collect()),
    }
}

/// What a set of mixes was made from: when any of it changes, the set is made again (kept
/// mixes are read back, so that costs little).
#[derive(Debug, Clone, PartialEq)]
struct Key {
    store: usize,
    sound: usize,
    day: String,
    discovery_daily: bool,
    generation: u64,
}

pub struct MixSet {
    pub mixes: Vec<Mix>,
    by_id: HashMap<String, usize>,
    /// Genre mixes, the genres you play most first.
    pub genres_by_taste: Vec<usize>,
    key: Key,
    /// Made with analysis results for (nearly) the whole library.
    pub analysed: bool,
}

impl MixSet {
    /// Analysis is on its way: moods and daily mixes are made from what it has so far.
    pub fn partial(&self, app: &App) -> bool {
        !self.analysed && app.sound.borrow().is_some()
    }
}

impl MixSet {
    pub fn get(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    pub fn of(&self, f: impl Fn(MixKind) -> bool) -> Vec<usize> {
        (0..self.mixes.len()).filter(|&i| f(self.mixes[i].kind)).collect()
    }
}

thread_local! {
    /// Titles by context id ("mix:mood:happy" → "Happy"), for the queue and Recents.
    static TITLES: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// The title of a mix context ("mix:daily:2"), as last made.
pub fn context_title(context: &str) -> Option<String> {
    TITLES.with(|t| t.borrow().get(context).cloned())
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

const DAY_MS: i64 = 86_400_000;
/// Familiarity halves every this many days.
const HALF_LIFE_DAYS: f64 = 120.0;
/// Forgotten: not played for this long.
const FORGOTTEN_DAYS: i64 = 182;
/// A mix shorter than this isn't shown.
const MIN_TRACKS: usize = 8;
/// Pools smaller than this make no mix (mood, genre, decade).
const MIN_POOL: usize = 15;

/// "2026-12-05" and "2026-W49" for today.
fn periods() -> (String, String) {
    let now = gtk::glib::DateTime::now_local().ok();
    let day = now.as_ref().and_then(|d| d.format("%Y-%m-%d").ok()).map(|s| s.to_string()).unwrap_or_default();
    let week = now.as_ref().map(|d| format!("{}-W{:02}", d.week_numbering_year(), d.week_of_year())).unwrap_or_default();
    (day, week)
}

/// A stable seed from text (FNV-1a).
fn seed(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

impl App {
    /// The current mixes, made again when the library, the analysis results, the date or
    /// their settings changed.
    pub fn mixes(&self) -> Rc<MixSet> {
        let key = Key {
            store: Rc::as_ptr(&self.store()) as usize,
            sound: self.sound.borrow().as_ref().map(|s| Arc::as_ptr(s) as usize).unwrap_or(0),
            day: periods().0,
            discovery_daily: self.settings.borrow().discovery_daily,
            generation: self.mix_generation.get(),
        };
        if let Some(m) = self.mix_set.borrow().as_ref()
            && m.key == key {
                return m.clone();
            }
        let set = Rc::new(build(self, key));
        *self.mix_set.borrow_mut() = Some(set.clone());
        set
    }

    /// The mixes as last made, for looking up a context (made now if there are none yet).
    /// Pages build with [`App::mixes`]; this one never swaps the set under a page on screen,
    /// whose cards refer to mixes by position.
    pub fn current_mixes(&self) -> Rc<MixSet> {
        let kept = self.mix_set.borrow().clone();
        kept.unwrap_or_else(|| self.mixes())
    }

    /// Make every mix afresh at the next look (after a history import).
    pub fn forget_mixes(&self) {
        if let Err(e) = self.lib.forget_mixes() {
            tracing::warn!("could not drop the kept mixes: {e:#}");
        }
        self.mix_generation.set(self.mix_generation.get() + 1);
    }

    /// Take a track out of today's mix (it was marked "not this mood").
    pub fn remove_from_mix(&self, mix_id: &str, track_id: i64) {
        if let Err(e) = self.lib.remove_from_mix(mix_id, track_id) {
            tracing::warn!("could not update the mix: {e:#}");
        }
        self.mix_generation.set(self.mix_generation.get() + 1);
    }
}

/// What the builders share.
struct Ctx<'a> {
    store: &'a Store,
    sound: Option<&'a Sound>,
    /// Familiarity by track index.
    fam: Vec<f64>,
    /// Familiarity by artist id (the sum over their tracks).
    artist_fam: HashMap<i64, f64>,
    /// Heard at all in the last 30 days (track ids).
    heard_month: HashSet<i64>,
    weights: Weights,
    now: i64,
}

impl Ctx<'_> {
    fn fam_norm(&self, t: usize) -> f64 {
        self.fam[t] / (self.fam[t] + 2.0)
    }

    fn artist_norm(&self, t: usize) -> f64 {
        let f: f64 = self.store.tracks[t].credits.iter().map(|c| self.artist_fam.get(&c.0).copied().unwrap_or(0.0)).fold(0.0, f64::max);
        f / (f + 5.0)
    }

    fn cand(&self, t: usize, weight: f64) -> Candidate {
        let tr = &self.store.tracks[t];
        Candidate {
            id: tr.id,
            weight,
            artists: tr.credits.iter().map(|c| c.0).collect(),
            album: tr.album.map(|a| self.store.albums[a].id),
            song: crate::radio::song_key(&tr.title, &tr.artist),
        }
    }

    fn ix(&self, id: i64) -> Option<usize> {
        self.store.track_ix.get(&id).copied()
    }

    fn same_artist(&self, a: i64, b: i64) -> bool {
        let (Some(a), Some(b)) = (self.ix(a), self.ix(b)) else { return false };
        let (ca, cb) = (&self.store.tracks[a].credits, &self.store.tracks[b].credits);
        ca.iter().any(|x| cb.iter().any(|y| x.0 == y.0))
    }

    /// Put picks in flow order when there are analysis results to do it with.
    fn flow(&self, ids: Vec<i64>) -> Vec<i64> {
        match self.sound {
            Some(s) if !s.index.is_empty() => mix::flow(&s.index, &ids, &self.weights, |a, b| self.same_artist(a, b)),
            _ => ids,
        }
    }

    /// The familiar-first weight genre and decade mixes draw by.
    fn favourite_weight(&self, t: usize) -> f64 {
        1.0 + 3.0 * self.fam_norm(t) + 1.5 * self.artist_norm(t)
    }

    /// Draw from `pool` with `caps`; when the caps leave the mix short of what the pool
    /// could give (few artists), draw again with looser ones.
    fn draw_relaxed(&self, pool: &[Candidate], n: usize, caps: Caps, rng_seed: u64) -> Vec<i64> {
        let ids = mix::pick(pool, n, caps, &mut Rng::new(rng_seed));
        if ids.len() >= n.min(pool.len() / 2) {
            return ids;
        }
        mix::pick(pool, n, Caps { per_artist: caps.per_artist * 2, per_album: caps.per_album * 2 }, &mut Rng::new(rng_seed))
    }

    fn discovery(&self, n: usize, rng_seed: u64) -> Vec<i64> {
        let s = self.store;
        let fresh = |t: usize| !self.heard_month.contains(&s.tracks[t].id);
        let mut pool: Vec<usize> = (0..s.tracks.len()).filter(|&t| s.plays(t) == 0 && fresh(t)).collect();
        if pool.len() < n * 3 {
            pool.extend((0..s.tracks.len()).filter(|&t| s.plays(t) == 1 && fresh(t)));
        }
        let in_pool: HashSet<i64> = pool.iter().map(|&t| s.tracks[t].id).collect();
        // With analysis: how close each track comes to one of the sounds you play most.
        let mut near: HashMap<i64, f32> = HashMap::new();
        if let Some(sound) = self.sound {
            let anchors: Vec<(i64, f64)> =
                (0..s.tracks.len()).filter(|&t| self.fam[t] > 0.0 && sound.index.has_vector(s.tracks[t].id)).map(|t| (s.tracks[t].id, self.fam[t])).collect();
            if anchors.len() >= 5 {
                let k = (anchors.len() / 15).clamp(1, 6);
                for g in mix::clusters(&sound.index, &anchors, k, &mut Rng::new(seed("taste"))) {
                    let Some(c) = sound.index.centroid(&g) else { continue };
                    for (id, sim) in sound.index.nearest(&c, 400, |id| !in_pool.contains(&id)) {
                        let e = near.entry(id).or_insert(f32::MIN);
                        *e = e.max(sim);
                    }
                }
            }
        }
        let top = near.values().copied().fold(f32::MIN, f32::max);
        let genre_fam = self.genre_shares();
        let cands: Vec<Candidate> = pool
            .iter()
            .map(|&t| {
                let w = if near.len() >= n {
                    near.get(&s.tracks[t].id).map(|&x| ((x - top) as f64 / 0.06).exp()).unwrap_or(0.0) * (1.0 + 0.5 * self.artist_norm(t))
                } else {
                    1.0 + 2.0 * s.tracks[t].genre.and_then(|g| genre_fam.get(&g)).copied().unwrap_or(0.0) + self.artist_norm(t)
                };
                self.cand(t, w)
            })
            .collect();
        let ids = mix::pick(&cands, n, Caps { per_artist: 1, per_album: 1 }, &mut Rng::new(rng_seed));
        self.flow(ids)
    }

    /// Each genre's share of your familiarity (0..1), by genre index.
    fn genre_shares(&self) -> HashMap<usize, f64> {
        let mut m: HashMap<usize, f64> = HashMap::new();
        for (t, f) in self.fam.iter().enumerate().filter(|(_, f)| **f > 0.0) {
            if let Some(g) = self.store.tracks[t].genre {
                *m.entry(g).or_default() += f;
            }
        }
        let total: f64 = m.values().sum();
        if total > 0.0 {
            m.values_mut().for_each(|v| *v /= total);
        }
        m
    }

    /// The sounds of what you listen to: (title, tracks) for each daily mix.
    fn daily(&self, n: usize, day: &str) -> Vec<(String, Vec<i64>)> {
        let Some(sound) = self.sound else { return Vec::new() };
        let s = self.store;
        let known: Vec<(i64, f64)> =
            (0..s.tracks.len()).filter(|&t| self.fam[t] > 0.0 && sound.index.has_vector(s.tracks[t].id)).map(|t| (s.tracks[t].id, self.fam[t])).collect();
        if known.len() < 12 {
            return Vec::new();
        }
        let k = ((known.len() as f64 / 25.0).round() as usize).clamp(1, 6);
        // A fixed seed: the sounds shift only as your listening does.
        let mut groups = mix::clusters(&sound.index, &known, k, &mut Rng::new(seed("daily")));
        groups.retain(|g| g.len() >= 5);
        let fam_of: HashMap<i64, f64> = known.iter().copied().collect();
        let mut used_titles = HashSet::new();
        let baseline = style_means(sound, sound.index.ids());
        let mut out = Vec::new();
        for (i, g) in groups.iter().enumerate() {
            let mut rng = Rng::new(seed(&format!("daily:{}:{day}", i + 1)));
            let mut p = Picker::new(Caps { per_artist: 3, per_album: 2 });
            let members: HashSet<i64> = g.iter().copied().collect();
            let familiar: Vec<Candidate> = g.iter().filter_map(|id| Some(self.cand(self.ix(*id)?, fam_of[id]))).collect();
            p.draw(&familiar, n * 2 / 5, &mut rng);
            if let Some(c) = sound.index.centroid(g) {
                let near = sound.index.nearest(&c, 300, |id| members.contains(&id));
                let top = near.first().map(|x| x.1).unwrap_or(0.0);
                let new: Vec<Candidate> =
                    near.iter().filter_map(|&(id, sim)| { let t = self.ix(id)?; Some(self.cand(t, ((sim - top) as f64 / 0.06).exp() * (1.0 + 0.3 * self.artist_norm(t)))) }).collect();
                p.draw(&new, n.saturating_sub(p.len()), &mut rng);
            }
            let title = style_title(sound, g, &baseline, &mut used_titles).unwrap_or_else(|| format!("Daily Mix {}", i + 1));
            out.push((title, self.flow(p.ids)));
        }
        out
    }

    fn forgotten(&self, n: usize, rng_seed: u64) -> Vec<i64> {
        let s = self.store;
        let cutoff = self.now - FORGOTTEN_DAYS * DAY_MS;
        let cands: Vec<Candidate> = (0..s.tracks.len())
            .filter(|&t| (s.liked(t) || s.plays(t) >= 3) && s.last_played(t).is_some_and(|l| l < cutoff))
            .map(|t| self.cand(t, s.plays(t) as f64 + if s.liked(t) { 3.0 } else { 0.0 }))
            .collect();
        self.flow(self.draw_relaxed(&cands, n, Caps { per_artist: 2, per_album: 2 }, rng_seed))
    }

    fn mood(&self, mood: Mood, excluded: &HashSet<(i64, Mood)>, n: usize, rng_seed: u64) -> Vec<i64> {
        let Some(sound) = self.sound else { return Vec::new() };
        let cands: Vec<Candidate> = sound
            .index
            .ids()
            .iter()
            .filter(|id| !excluded.contains(&(**id, mood)))
            .filter_map(|&id| {
                let t = self.ix(id)?;
                let p = sound.moods_of(id).into_iter().find(|m| m.0 == mood)?.1 as f64;
                // Percentiles run from 0.75: the clearest of the mood weigh most.
                Some(self.cand(t, ((p - 0.7) / 0.3).powi(2) * (1.0 + 0.5 * self.fam_norm(t))))
            })
            .collect();
        if cands.len() < MIN_POOL {
            return Vec::new();
        }
        self.flow(self.draw_relaxed(&cands, n, Caps { per_artist: 2, per_album: 2 }, rng_seed))
    }

    fn favourites_of(&self, tracks: &[usize], n: usize, rng_seed: u64) -> Vec<i64> {
        if tracks.len() < MIN_POOL {
            return Vec::new();
        }
        let cands: Vec<Candidate> = tracks.iter().map(|&t| self.cand(t, self.favourite_weight(t))).collect();
        self.flow(self.draw_relaxed(&cands, n, Caps { per_artist: 2, per_album: 2 }, rng_seed))
    }
}

/// Mean activation of each Discogs style over `ids`.
fn style_means(sound: &Sound, ids: &[i64]) -> HashMap<u16, f32> {
    let mut m: HashMap<u16, f32> = HashMap::new();
    let mut n = 0usize;
    for st in ids.iter().filter_map(|id| sound.styles.get(id)) {
        n += 1;
        for &(s, a) in st {
            *m.entry(s).or_default() += a;
        }
    }
    if n > 0 {
        m.values_mut().for_each(|v| *v /= n as f32);
    }
    m
}

/// "Indie Folk & Slowcore": the two styles that mark a group out from the library (present
/// in it, and more so than across the library), not yet used by another mix.
fn style_title(sound: &Sound, group: &[i64], baseline: &HashMap<u16, f32>, used: &mut HashSet<String>) -> Option<String> {
    let mean = style_means(sound, group);
    let mut ranked: Vec<(f32, u16)> = mean
        .iter()
        .filter(|(_, m)| **m >= 0.03)
        .map(|(&s, &m)| (m * (m / baseline.get(&s).copied().unwrap_or(m).max(1e-4)).ln().max(0.0) + m * 0.25, s))
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let names: Vec<&str> = ranked.iter().map(|x| Sound::style_name(x.1)).filter(|n| !n.is_empty()).take(4).collect();
    let mut tries: Vec<String> = Vec::new();
    for (a, b) in [(0, 1), (0, 2), (1, 2), (0, 3), (1, 3)] {
        if let (Some(x), Some(y)) = (names.get(a), names.get(b)) {
            tries.push(format!("{x} & {y}"));
        }
    }
    tries.extend(names.iter().map(|n| n.to_string()));
    let t = tries.into_iter().find(|t| !used.contains(t))?;
    used.insert(t.clone());
    Some(t)
}

/// "Big Thief, Adrianne Lenker, Mabe Fratti and more": the artists with the most tracks in it.
fn artists_line(store: &Store, tracks: &[usize]) -> String {
    let mut count: Vec<(String, usize, usize)> = Vec::new();
    for (pos, &t) in tracks.iter().enumerate() {
        let Some((_, name)) = store.tracks[t].credits.first() else { continue };
        match count.iter_mut().find(|c| &c.0 == name) {
            Some(c) => c.1 += 1,
            None => count.push((name.clone(), 1, pos)),
        }
    }
    count.sort_by_key(|c| (std::cmp::Reverse(c.1), c.2));
    let names: Vec<&str> = count.iter().take(3).map(|c| c.0.as_str()).collect();
    match (names.len(), count.len()) {
        (0, _) => String::new(),
        (n, all) if all > n => format!("{} and more", names.join(", ")),
        _ => names.join(", "),
    }
}

fn arts(store: &Store, tracks: &[usize]) -> Vec<Art> {
    let mut seen = HashSet::new();
    tracks.iter().filter_map(|&t| store.tracks[t].art.clone()).filter(|a| seen.insert(a.id())).take(4).collect()
}

fn build(app: &App, key: Key) -> MixSet {
    let t0 = Instant::now();
    let store = app.store();
    let sound = app.sound.borrow().clone();
    let now = now_ms();
    let conn = app.lib.reader().ok();
    let plays = conn.as_ref().and_then(|c| Library::counted_plays(c).ok()).unwrap_or_default();
    let heard_month = conn.as_ref().and_then(|c| Library::heard_since(c, now - 30 * DAY_MS).ok()).unwrap_or_default();
    let stored: HashMap<String, StoredMix> =
        conn.as_ref().and_then(|c| Library::stored_mixes(c).ok()).unwrap_or_default().into_iter().map(|m| (m.id.clone(), m)).collect();
    let excluded = app.mood_exclusions.borrow().clone();
    // Results for nearly the whole library (mixes made before that are made again).
    let analysed = sound.as_ref().is_some_and(|s| s.index.len() * 10 >= store.tracks.len() * 9);

    let mut fam = vec![0.0f64; store.tracks.len()];
    let mut month: HashMap<usize, i64> = HashMap::new();
    for &(id, at) in &plays {
        let Some(&t) = store.track_ix.get(&id) else { continue };
        let age_days = (now - at).max(0) as f64 / DAY_MS as f64;
        fam[t] += 0.5f64.powf(age_days / HALF_LIFE_DAYS);
        if now - at <= 30 * DAY_MS {
            *month.entry(t).or_default() += 1;
        }
    }
    for (t, f) in fam.iter_mut().enumerate() {
        if store.liked(t) {
            *f += 3.0;
        }
    }
    let mut artist_fam: HashMap<i64, f64> = HashMap::new();
    for (t, f) in fam.iter().enumerate().filter(|(_, f)| **f > 0.0) {
        for c in &store.tracks[t].credits {
            *artist_fam.entry(c.0).or_default() += f;
        }
    }
    let weights = app.radio_weights();
    let ctx = Ctx { store: &store, sound: sound.as_deref(), fam, artist_fam, heard_month, weights, now };

    let (day, week) = periods();
    let discovery_period = if key.discovery_daily { day.clone() } else { week.clone() };
    let mut to_save: Vec<StoredMix> = Vec::new();
    let mut made = 0usize;
    // A kept mix of this period, if it can still be used.
    let kept = |id: &str, period: &str| -> Option<(Vec<usize>, Option<String>)> {
        let m = stored.get(id).filter(|m| m.period == period && (m.analysed || !analysed))?;
        let tracks: Vec<usize> = m.tracks.iter().filter_map(|t| store.track_ix.get(t).copied()).collect();
        // Kept empty too (too few tracks for it today), so it isn't tried again at every look.
        (m.tracks.is_empty() || (!tracks.is_empty() && tracks.len() * 5 >= m.tracks.len() * 4)).then(|| (tracks, m.title.clone()))
    };
    let to_ix = |ids: &[i64]| -> Vec<usize> { ids.iter().filter_map(|t| store.track_ix.get(t).copied()).collect() };
    let mut mixes: Vec<Mix> = Vec::new();
    let push = |mixes: &mut Vec<Mix>, id: String, kind: MixKind, title: String, about: String, tracks: Vec<usize>, rotation: Rotation| {
        if tracks.len() < MIN_TRACKS {
            return;
        }
        let subtitle = artists_line(&store, &tracks);
        let art = arts(&store, &tracks);
        mixes.push(Mix { id, kind, title, subtitle, about, tracks, rotation, art });
    };
    // Kept for the period, or made now (and kept).
    let periodic = |to_save: &mut Vec<StoredMix>, made: &mut usize, id: &str, period: &str, make: &mut dyn FnMut() -> Vec<i64>| -> Vec<usize> {
        if let Some((t, _)) = kept(id, period) {
            return t;
        }
        let ids = make();
        *made += 1;
        to_save.push(StoredMix { id: id.to_string(), period: period.to_string(), analysed, title: None, subtitle: None, tracks: ids.clone() });
        to_ix(&ids)
    };

    // Made for you.
    let rot = if key.discovery_daily { Rotation::Daily } else { Rotation::Weekly };
    let tracks = periodic(&mut to_save, &mut made, "discovery", &discovery_period, &mut || ctx.discovery(30, seed(&format!("discovery:{discovery_period}"))));
    let about = if ctx.sound.is_some() {
        "Tracks you haven't played yet, chosen to sound like what you play most."
    } else {
        "Tracks you haven't played yet, leaning towards the genres and artists you play most."
    };
    push(&mut mixes, "discovery".into(), MixKind::Discovery, "Discovery".into(), about.into(), tracks, rot);

    // Daily mixes: kept as a family (all of today's, or a new set).
    let mut daily: Vec<(String, Vec<usize>)> = (1..=6)
        .map_while(|n| kept(&format!("daily:{n}"), &day).map(|(t, title)| (title.unwrap_or_else(|| format!("Daily Mix {n}")), t)))
        .collect();
    if daily.is_empty() && ctx.sound.is_some() {
        for (n, (title, ids)) in ctx.daily(40, &day).into_iter().enumerate() {
            made += 1;
            to_save.push(StoredMix { id: format!("daily:{}", n + 1), period: day.clone(), analysed, title: Some(title.clone()), subtitle: None, tracks: ids.clone() });
            daily.push((title, to_ix(&ids)));
        }
    }
    for (n, (title, tracks)) in daily.into_iter().enumerate() {
        let about = "Tracks you play a lot in this sound, and others like them from your library.".to_string();
        push(&mut mixes, format!("daily:{}", n + 1), MixKind::Daily(n + 1), title, about, tracks, Rotation::Daily);
    }

    let tracks = periodic(&mut to_save, &mut made, "forgotten", &week, &mut || ctx.forgotten(30, seed(&format!("forgotten:{week}"))));
    push(&mut mixes, "forgotten".into(), MixKind::Forgotten, "Forgotten favourites".into(), "Tracks you loved and haven't played in over six months.".into(), tracks, Rotation::Weekly);

    // Moods.
    if ctx.sound.is_some() {
        for (m, name) in MOODS {
            let id = format!("mood:{}", m.id());
            let tracks = periodic(&mut to_save, &mut made, &id, &day, &mut || ctx.mood(m, &excluded, 50, seed(&format!("{id}:{day}"))));
            let about = format!("Tracks that sound {}, as the analysis hears them. Not right for one? Mark it “Not {}” from its mood chip or menu.", name.to_lowercase(), name.to_lowercase());
            push(&mut mixes, id, MixKind::Mood(m), name.to_string(), about, tracks, Rotation::Daily);
        }
    }

    // Your top tracks and what's new: they follow the library.
    let mut most: Vec<usize> = (0..store.tracks.len()).filter(|&t| store.plays(t) > 0).collect();
    most.sort_by_key(|&t| (std::cmp::Reverse(store.plays(t)), std::cmp::Reverse(store.last_played(t)), t));
    most.truncate(50);
    if most.len() >= 10 {
        push(&mut mixes, "top:all".into(), MixKind::TopAll, "Most played".into(), "Your most played tracks, by counted plays.".into(), most, Rotation::Live);
    }
    let mut recent_top: Vec<(usize, i64)> = month.into_iter().collect();
    recent_top.sort_by_key(|&(t, n)| (std::cmp::Reverse(n), std::cmp::Reverse(store.last_played(t)), t));
    let recent_top: Vec<usize> = recent_top.into_iter().take(30).map(|x| x.0).collect();
    if recent_top.len() >= 10 {
        push(&mut mixes, "top:month".into(), MixKind::TopMonth, "Last 30 days".into(), "Your most played tracks of the last 30 days.".into(), recent_top, Rotation::Live);
    }
    let mut newest: Vec<usize> = (0..store.tracks.len()).collect();
    newest.sort_by_key(|&t| (std::cmp::Reverse(store.tracks[t].added_at), t));
    newest.truncate(50);
    push(&mut mixes, "recent".into(), MixKind::Recent, "Recently added".into(), "The newest tracks in your library.".into(), newest, Rotation::Live);

    // Genres, the ones you play most first (then the biggest).
    let shares = ctx.genre_shares();
    let mut genres: Vec<usize> = (0..store.genres.len()).filter(|&g| store.genres[g].tracks.len() >= MIN_POOL).collect();
    genres.sort_by(|&a, &b| {
        let (fa, fb) = (shares.get(&a).copied().unwrap_or(0.0), shares.get(&b).copied().unwrap_or(0.0));
        fb.total_cmp(&fa).then(store.genres[b].tracks.len().cmp(&store.genres[a].tracks.len()))
    });
    let mut genres_by_taste = Vec::new();
    for g in genres {
        let genre = &store.genres[g];
        let id = format!("genre:{}", genre.id);
        let tracks = periodic(&mut to_save, &mut made, &id, &day, &mut || ctx.favourites_of(&genre.tracks, 50, seed(&format!("{id}:{day}"))));
        let before = mixes.len();
        let about = format!("{} from your library, with your favourites more often.", genre.name);
        push(&mut mixes, id, MixKind::Genre(genre.id), format!("{} Mix", genre.name), about, tracks, Rotation::Daily);
        if mixes.len() > before {
            genres_by_taste.push(before);
        }
    }

    // Decades, by original release year.
    let mut decades: HashMap<i32, Vec<usize>> = HashMap::new();
    for (t, tr) in store.tracks.iter().enumerate() {
        if let Some(y) = tr.year.filter(|y| (1900..=2100).contains(y)) {
            decades.entry(y / 10 * 10).or_default().push(t);
        }
    }
    let mut years: Vec<i32> = decades.keys().copied().collect();
    years.sort();
    for y in years {
        let id = format!("decade:{y}");
        let tracks = periodic(&mut to_save, &mut made, &id, &day, &mut || ctx.favourites_of(&decades[&y], 50, seed(&format!("{id}:{day}"))));
        let about = format!("Released in the {y}s (the original release year), with your favourites more often.");
        push(&mut mixes, id, MixKind::Decade(y), format!("{y}s"), about, tracks, Rotation::Daily);
    }

    if let Err(e) = app.lib.save_mixes(&to_save) {
        tracing::warn!("could not keep the mixes: {e:#}");
    }
    let by_id: HashMap<String, usize> = mixes.iter().enumerate().map(|(i, m)| (m.id.clone(), i)).collect();
    TITLES.with(|t| {
        let mut t = t.borrow_mut();
        for m in &mixes {
            t.insert(m.context(), m.title.clone());
        }
    });
    tracing::info!("{} mixes ready in {} ms ({} made now)", mixes.len(), t0.elapsed().as_millis(), made);
    MixSet { mixes, by_id, genres_by_taste, key, analysed }
}
