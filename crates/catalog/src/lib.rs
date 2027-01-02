//! An in-memory snapshot of the library, as both apps show it: tracks with their artist links,
//! albums, artists, genres, playlists (missing entries kept), likes and play stats. Made again
//! whenever the library changes; pages refer to items by index into it.
//!
//! What a cover is differs between the apps: each says how to make one ([`Covers`]).

pub mod search;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::path::{Path, PathBuf};

use vinile_library::Library;
use vinile_library::user::PlayStats;

use crate::search::{SearchIndex, fold};

/// The covers of one of the apps.
pub trait Covers {
    type Art: Clone;
    type Id: Hash + Eq;
    /// The cover `hash` of the library's artwork cache, with the colours that go with it
    /// (`#rrggbb`). Asked once for each.
    fn cover(&mut self, hash: &str, tint: Option<String>, accent: Option<String>) -> Self::Art;
    /// A playlist's own cover: `custom` is the file the user gave it, `list` the playlist's.
    fn of_playlist(&mut self, custom: Option<&str>, list: &Path) -> Option<Self::Art>;
    /// The same for two that show the same picture.
    fn id(art: &Self::Art) -> Self::Id;
}

#[derive(Clone)]
pub struct Rg {
    pub track_gain: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain: Option<f32>,
    pub album_peak: Option<f32>,
}

#[derive(Clone)]
pub struct Track<A> {
    pub id: i64,
    pub path: PathBuf,
    pub rel: String,
    pub title: String,
    /// The ARTIST tag as written.
    pub artist: String,
    /// Each credited artist (id, name), for links.
    pub credits: Vec<(i64, String)>,
    pub album: Option<usize>,
    pub album_title: String,
    pub album_artist: String,
    pub genre: Option<usize>,
    pub genre_name: String,
    pub year: Option<i32>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub duration: f64,
    pub codec: String,
    pub lossless: bool,
    pub sample_rate: u32,
    pub bit_depth: Option<u32>,
    pub bitrate: u32,
    pub channels: u32,
    pub size: u64,
    pub art: Option<A>,
    pub added_at: i64,
    pub rg: Rg,
    pub lyrics: u8,
}

pub fn khz(rate: u32) -> String {
    let k = rate as f64 / 1000.0;
    if k.fract() == 0.0 { format!("{k:.0}") } else { format!("{k:.1}") }
}

impl<A> Track<A> {
    /// "FLAC · 24-bit · 96 kHz · 2116 kbps"
    pub fn quality(&self) -> String {
        match self.bit_depth.filter(|_| self.lossless) {
            Some(b) => format!("{} · {}-bit · {} kHz · {} kbps", self.codec, b, khz(self.sample_rate), self.bitrate),
            None => format!("{} · {} kHz · {} kbps", self.codec, khz(self.sample_rate), self.bitrate),
        }
    }
    /// "FLAC 24/96" or "MP3 320"
    pub fn short_quality(&self) -> String {
        match self.bit_depth.filter(|_| self.lossless) {
            Some(b) => format!("{} {}/{}", self.codec, b, khz(self.sample_rate)),
            None => format!("{} {}", self.codec, self.bitrate),
        }
    }
}

pub struct Album<A> {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub artist_id: Option<i64>,
    pub compilation: bool,
    pub year: Option<i32>,
    pub tracks: Vec<usize>,
    pub art: Option<A>,
    pub added_at: i64,
}

pub struct Artist<A> {
    pub id: i64,
    pub name: String,
    /// Tracks crediting this artist.
    pub tracks: Vec<usize>,
    /// Albums with this album artist.
    pub albums: Vec<usize>,
    /// Other albums with a track crediting this artist.
    pub appears_on: Vec<usize>,
    pub art: Option<A>,
}

pub struct Genre<A> {
    pub id: i64,
    pub name: String,
    pub tracks: Vec<usize>,
    pub arts: Vec<A>,
}

#[derive(Clone)]
pub struct PEntry {
    pub track: Option<usize>,
    pub location: String,
}

pub struct Playlist<A> {
    pub id: i64,
    pub rel: String,
    pub title: String,
    pub file: String,
    pub entries: Vec<PEntry>,
    /// Its own cover, if it has one.
    pub cover: Option<A>,
    /// Up to four of its tracks' covers, for when it hasn't.
    pub mosaic: Vec<A>,
}

impl<A> Playlist<A> {
    pub fn tracks(&self) -> Vec<usize> {
        self.entries.iter().filter_map(|e| e.track).collect()
    }
}

pub struct Store<A> {
    pub tracks: Vec<Track<A>>,
    pub albums: Vec<Album<A>>,
    pub artists: Vec<Artist<A>>,
    pub genres: Vec<Genre<A>>,
    pub playlists: Vec<Playlist<A>>,
    pub track_ix: HashMap<i64, usize>,
    pub path_ix: HashMap<PathBuf, usize>,
    pub album_ix: HashMap<i64, usize>,
    pub artist_ix: HashMap<i64, usize>,
    pub genre_ix: HashMap<i64, usize>,
    pub playlist_ix: HashMap<i64, usize>,
    pub likes: RefCell<HashSet<i64>>,
    pub stats: HashMap<i64, PlayStats>,
    pub search: SearchIndex,
}

impl<A> Default for Store<A> {
    fn default() -> Self {
        Store {
            tracks: Vec::new(),
            albums: Vec::new(),
            artists: Vec::new(),
            genres: Vec::new(),
            playlists: Vec::new(),
            track_ix: HashMap::new(),
            path_ix: HashMap::new(),
            album_ix: HashMap::new(),
            artist_ix: HashMap::new(),
            genre_ix: HashMap::new(),
            playlist_ix: HashMap::new(),
            likes: RefCell::default(),
            stats: HashMap::new(),
            search: SearchIndex::default(),
        }
    }
}

/// Sort key that ignores case, accents and a leading "The ".
pub fn sort_key(s: &str) -> String {
    let f = fold(s);
    f.strip_prefix("the ").map(str::to_string).unwrap_or(f)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlbumOrder {
    Artist,
    Title,
    /// The newest first, as the next one.
    Year,
    Added,
}

/// A track's (year, original year) tags.
pub type YearTags = (Option<i32>, Option<i32>);

/// An album's year, from its tracks' (year, original year) tags. The original year counts when
/// every track that has one agrees (a reissue or remaster: the album's first release); when they
/// differ, they are each recording's first release (a single that came out earlier, a track
/// first heard elsewhere) and say nothing about the album. Then the year most tracks give wins;
/// if none does, the latest (a compilation is no older than its newest track). One odd track no
/// longer drags the whole album back to its year.
pub fn album_year(tracks: &[YearTags]) -> Option<i32> {
    let originals: Vec<i32> = tracks.iter().filter_map(|t| t.1).collect();
    if let Some(&first) = originals.first()
        && originals.iter().all(|&o| o == first)
        && originals.len() * 2 >= tracks.len()
    {
        return Some(first);
    }
    let mut years: Vec<i32> = tracks.iter().filter_map(|t| t.0).collect();
    if years.is_empty() {
        years = originals;
    }
    let mut counts: HashMap<i32, usize> = HashMap::new();
    for y in years {
        *counts.entry(y).or_default() += 1;
    }
    counts.into_iter().max_by_key(|&(y, n)| (n, y)).map(|(y, _)| y)
}

impl<A: Clone> Store<A> {
    pub fn load<C: Covers<Art = A>>(lib: &Library, covers: &mut C) -> anyhow::Result<Store<A>> {
        let c = lib.reader()?;
        let mut s = Store::default();
        let mut arts: HashMap<String, A> = HashMap::new();

        // Albums, artists, genres first (tracks refer to them).
        let mut q = c.prepare("SELECT id, title, artist_id, artist_display, compilation FROM albums")?;
        let rows = q.query_map([], |r| {
            Ok(Album {
                id: r.get(0)?,
                title: r.get(1)?,
                artist_id: r.get(2)?,
                artist: r.get(3)?,
                compilation: r.get(4)?,
                year: None,
                tracks: Vec::new(),
                art: None,
                added_at: 0,
            })
        })?;
        for a in rows {
            let a = a?;
            s.album_ix.insert(a.id, s.albums.len());
            s.albums.push(a);
        }
        let mut q = c.prepare("SELECT id, name FROM artists")?;
        for a in q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (id, name) = a?;
            s.artist_ix.insert(id, s.artists.len());
            s.artists.push(Artist { id, name, tracks: Vec::new(), albums: Vec::new(), appears_on: Vec::new(), art: None });
        }
        let mut q = c.prepare("SELECT id, name FROM genres")?;
        for g in q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (id, name) = g?;
            s.genre_ix.insert(id, s.genres.len());
            s.genres.push(Genre { id, name, tracks: Vec::new(), arts: Vec::new() });
        }

        let mut credits: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
        let mut q = c.prepare(
            "SELECT ta.track_id, ta.artist_id, ar.name FROM track_artists ta
             JOIN artists ar ON ar.id = ta.artist_id ORDER BY ta.track_id, ta.position",
        )?;
        for r in q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))? {
            let (t, a, n) = r?;
            credits.entry(t).or_default().push((a, n));
        }

        let mut q = c.prepare(
            "SELECT t.id, t.path, t.title, t.artist_display, t.album_id, t.genre_id,
                    COALESCE(t.original_year, t.year), t.track_no, t.disc_no, t.duration_ms, t.codec, t.lossless,
                    t.sample_rate, t.bit_depth, t.bitrate, t.channels, t.size, t.art_hash, w.tint, w.accent,
                    t.added_at, t.rg_track_gain, t.rg_track_peak, t.rg_album_gain, t.rg_album_peak, t.lyrics,
                    t.year, t.original_year
             FROM tracks t LEFT JOIN artwork w ON w.hash = t.art_hash
             WHERE t.missing_since IS NULL",
        )?;
        let mut rows = q.query([])?;
        // Each album's (year, original year) per track: its own year is worked out from them.
        let mut album_years: HashMap<usize, Vec<YearTags>> = HashMap::new();
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let rel: String = r.get(1)?;
            let album_id: Option<i64> = r.get(4)?;
            let genre_id: Option<i64> = r.get(5)?;
            let hash: Option<String> = r.get(17)?;
            let art = match hash {
                Some(h) => {
                    let art = arts.entry(h.clone()).or_insert_with(|| covers.cover(&h, r.get(18).ok(), r.get(19).ok()));
                    Some(art.clone())
                }
                None => None,
            };
            let album = album_id.and_then(|a| s.album_ix.get(&a).copied());
            if let Some(a) = album {
                album_years.entry(a).or_default().push((r.get(26)?, r.get(27)?));
            }
            let genre = genre_id.and_then(|g| s.genre_ix.get(&g).copied());
            let f32o = |v: Option<f64>| v.map(|x| x as f32);
            let t = Track {
                id,
                path: lib.root().join(&rel),
                rel,
                title: r.get(2)?,
                artist: r.get(3)?,
                credits: credits.remove(&id).unwrap_or_default(),
                album,
                album_title: album.map(|a| s.albums[a].title.clone()).unwrap_or_default(),
                album_artist: album.map(|a| s.albums[a].artist.clone()).unwrap_or_default(),
                genre,
                genre_name: genre.map(|g| s.genres[g].name.clone()).unwrap_or_default(),
                year: r.get(6)?,
                track_no: r.get::<_, Option<i64>>(7)?.map(|n| n as u32),
                disc_no: r.get::<_, Option<i64>>(8)?.map(|n| n as u32),
                duration: r.get::<_, i64>(9)? as f64 / 1000.0,
                codec: r.get(10)?,
                lossless: r.get(11)?,
                sample_rate: r.get::<_, Option<i64>>(12)?.unwrap_or(44100) as u32,
                bit_depth: r.get::<_, Option<i64>>(13)?.map(|b| b as u32),
                bitrate: r.get::<_, Option<i64>>(14)?.unwrap_or(0) as u32,
                channels: r.get::<_, Option<i64>>(15)?.unwrap_or(2) as u32,
                size: r.get::<_, i64>(16)? as u64,
                art,
                added_at: r.get(20)?,
                rg: Rg {
                    track_gain: f32o(r.get(21)?),
                    track_peak: f32o(r.get(22)?),
                    album_gain: f32o(r.get(23)?),
                    album_peak: f32o(r.get(24)?),
                },
                lyrics: r.get::<_, i64>(25)? as u8,
            };
            let i = s.tracks.len();
            s.track_ix.insert(id, i);
            s.path_ix.insert(t.path.clone(), i);
            s.tracks.push(t);
        }
        drop(rows);
        drop(q);

        // Default order: album artist, album, disc, track (what "Tracks" shows first).
        let mut order: Vec<usize> = (0..s.tracks.len()).collect();
        order.sort_by_cached_key(|&i| {
            let t = &s.tracks[i];
            (sort_key(&t.album_artist), sort_key(&t.album_title), t.disc_no.unwrap_or(0), t.track_no.unwrap_or(0), sort_key(&t.title))
        });
        let remap: HashMap<usize, usize> = order.iter().enumerate().map(|(new, &old)| (old, new)).collect();
        let mut tracks: Vec<Option<Track<A>>> = std::mem::take(&mut s.tracks).into_iter().map(Some).collect();
        s.tracks = order.iter().map(|&o| tracks[o].take().unwrap()).collect();
        for v in s.track_ix.values_mut() {
            *v = remap[v];
        }
        for v in s.path_ix.values_mut() {
            *v = remap[v];
        }

        for (a, years) in &album_years {
            s.albums[*a].year = album_year(years);
        }

        // Membership.
        for (i, t) in s.tracks.iter().enumerate() {
            if let Some(a) = t.album {
                let al = &mut s.albums[a];
                al.tracks.push(i);
                if al.art.is_none() {
                    al.art = t.art.clone();
                }
                al.added_at = al.added_at.max(t.added_at);
            }
            if let Some(g) = t.genre {
                s.genres[g].tracks.push(i);
            }
            for (aid, _) in &t.credits {
                if let Some(&ai) = s.artist_ix.get(aid) {
                    s.artists[ai].tracks.push(i);
                }
            }
        }
        for al in &mut s.albums {
            let tracks = &s.tracks;
            al.tracks.sort_by_key(|&i| (tracks[i].disc_no.unwrap_or(0), tracks[i].track_no.unwrap_or(u32::MAX), i));
        }
        for (ai, al) in s.albums.iter().enumerate() {
            if al.tracks.is_empty() {
                continue;
            }
            if let Some(&x) = al.artist_id.and_then(|id| s.artist_ix.get(&id)) {
                s.artists[x].albums.push(ai);
            }
        }
        for x in 0..s.artists.len() {
            let own: HashSet<usize> = s.artists[x].albums.iter().copied().collect();
            let mut other: Vec<usize> =
                s.artists[x].tracks.iter().filter_map(|&t| s.tracks[t].album).filter(|a| !own.contains(a)).collect();
            other.sort_unstable();
            other.dedup();
            let years = |v: &mut Vec<usize>, albums: &Vec<Album<A>>| {
                v.sort_by_key(|&a| (std::cmp::Reverse(albums[a].year.unwrap_or(0)), sort_key(&albums[a].title)))
            };
            years(&mut other, &s.albums);
            let mut mine = std::mem::take(&mut s.artists[x].albums);
            years(&mut mine, &s.albums);
            s.artists[x].art = mine.iter().chain(other.iter()).find_map(|&a| s.albums[a].art.clone());
            s.artists[x].albums = mine;
            s.artists[x].appears_on = other;
        }
        for g in &mut s.genres {
            let mut seen = HashSet::new();
            for &t in &g.tracks {
                if let Some(a) = &s.tracks[t].art
                    && seen.insert(C::id(a)) {
                        g.arts.push(a.clone());
                        if g.arts.len() == 4 {
                            break;
                        }
                    }
            }
        }

        // Playlists, with unresolved entries kept.
        let custom = Library::playlist_covers(&c).unwrap_or_default();
        let mut q = c.prepare("SELECT id, path, title FROM playlists ORDER BY title COLLATE NOCASE")?;
        let lists: Vec<(i64, String, String)> =
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
        let mut eq = c.prepare("SELECT location, track_id FROM playlist_entries WHERE playlist_id = ?1 ORDER BY position")?;
        for (id, rel, title) in lists {
            let entries: Vec<PEntry> = eq
                .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)))?
                .map(|e| {
                    e.map(|(location, tid)| PEntry { location, track: tid.and_then(|t| s.track_ix.get(&t).copied()) })
                })
                .collect::<Result<_, _>>()?;
            let abs = lib.root().join(&rel);
            let cover = covers.of_playlist(custom.get(&rel).map(String::as_str), &abs);
            let mut mosaic = Vec::new();
            let mut seen = HashSet::new();
            for e in &entries {
                if let Some(a) = e.track.and_then(|t| s.tracks[t].art.clone())
                    && seen.insert(C::id(&a)) {
                        mosaic.push(a);
                        if mosaic.len() == 4 {
                            break;
                        }
                    }
            }
            let file = std::path::Path::new(&rel).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            s.playlist_ix.insert(id, s.playlists.len());
            s.playlists.push(Playlist { id, rel, title, file, entries, cover, mosaic });
        }

        s.likes = RefCell::new(Library::likes(&c).unwrap_or_default());
        s.stats = Library::play_stats(&c).unwrap_or_default();
        s.search = SearchIndex::build(&s);
        Ok(s)
    }

    /// The albums with tracks, in one of the orders a list of them has.
    pub fn albums_by(&self, order: AlbumOrder) -> Vec<usize> {
        let al = &self.albums;
        let mut ids: Vec<usize> = (0..al.len()).filter(|&i| !al[i].tracks.is_empty()).collect();
        match order {
            AlbumOrder::Artist => ids.sort_by_cached_key(|&i| (sort_key(&al[i].artist), al[i].year.unwrap_or(0), sort_key(&al[i].title))),
            AlbumOrder::Title => ids.sort_by_cached_key(|&i| sort_key(&al[i].title)),
            AlbumOrder::Year => ids.sort_by_key(|&i| (std::cmp::Reverse(al[i].year.unwrap_or(0)), i)),
            AlbumOrder::Added => ids.sort_by_key(|&i| (std::cmp::Reverse(al[i].added_at), i)),
        }
        ids
    }

    /// The artists with tracks, by name.
    pub fn artists_by_name(&self) -> Vec<usize> {
        let mut ids: Vec<usize> = (0..self.artists.len()).filter(|&i| !self.artists[i].tracks.is_empty()).collect();
        ids.sort_by_cached_key(|&i| sort_key(&self.artists[i].name));
        ids
    }

    pub fn liked(&self, t: usize) -> bool {
        self.likes.borrow().contains(&self.tracks[t].id)
    }

    pub fn plays(&self, t: usize) -> i64 {
        self.stats.get(&self.tracks[t].id).map(|s| s.plays).unwrap_or(0)
    }

    pub fn last_played(&self, t: usize) -> Option<i64> {
        self.stats.get(&self.tracks[t].id).and_then(|s| s.last_played_ms)
    }

    pub fn duration_of(&self, tracks: &[usize]) -> f64 {
        tracks.iter().map(|&t| self.tracks[t].duration).sum()
    }

    /// The best quality among these tracks, as a badge ("FLAC 24/96").
    pub fn badge(&self, tracks: &[usize]) -> Option<String> {
        tracks
            .iter()
            .map(|&t| &self.tracks[t])
            .max_by_key(|t| (t.lossless, t.bit_depth.unwrap_or(0), t.sample_rate, t.bitrate))
            .map(|t| t.short_quality())
    }

    /// Artist tracks ranked by your plays, then album order.
    pub fn top_tracks(&self, artist: usize) -> Vec<usize> {
        let mut v = self.artists[artist].tracks.clone();
        v.sort_by_key(|&t| (std::cmp::Reverse(self.plays(t)), std::cmp::Reverse(self.last_played(t)), t));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::album_year;

    #[test]
    fn an_albums_year_is_what_its_tracks_mostly_say() {
        // A track first released on an earlier single doesn't make the album older.
        let ok_computer: Vec<_> = (0..12).map(|i| (Some(1997), Some(if i == 10 { 1995 } else { 1997 }))).collect();
        assert_eq!(album_year(&ok_computer), Some(1997));
        // Fixed tags: the year tags agree now, a stale original date on one track is outvoted.
        let fixed = [(Some(2005), Some(2005)), (Some(2005), Some(1999)), (Some(2005), None)];
        assert_eq!(album_year(&fixed), Some(2005));
        // One odd year among many.
        let odd = [(Some(2005), None), (Some(1999), None), (Some(2005), None), (Some(2005), None)];
        assert_eq!(album_year(&odd), Some(2005));
        // A remaster: every track carries the first release's year.
        let remaster = [(Some(2011), Some(1973)), (Some(2011), Some(1973)), (Some(2011), None)];
        assert_eq!(album_year(&remaster), Some(1973));
        // A compilation of many years: its newest track.
        let best_of = [(Some(1967), None), (Some(1971), None), (Some(1968), None)];
        assert_eq!(album_year(&best_of), Some(1971));
        assert_eq!(album_year(&[(None, None)]), None);
        assert_eq!(album_year(&[(None, Some(1980))]), Some(1980));
    }
}
