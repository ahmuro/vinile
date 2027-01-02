//! The library as the screens show it: everything in it at once, which Kotlin keeps and draws
//! from. Made again after each sync and each change to a playlist. Items refer to each other by
//! their place in these lists; what it is made from, and its orders, are the desktop's
//! (`vinile_catalog`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use vinile_catalog::{AlbumOrder, Covers, Store, search, sort_key};
use vinile_library::Library;
use vinile_library::edit::EntryRef;
use vinile_sync::Phone;

use crate::{Core, CoreError};
use crate::core::{artists, lock, small};

/// A cover, with its colours (`#rrggbb`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Picture {
    /// Of the library's covers (`<Books::art>/<key>-<size>.jpg`: 104, 300 and 640), or the path
    /// of a picture if it starts with "/".
    pub key: String,
    pub tint: Option<String>,
    pub accent: Option<String>,
}

/// Where the song of a track is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Place {
    Here,
    /// It was, and something else deleted it.
    Gone,
    /// Only on the computer.
    Away,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Credit {
    pub name: String,
    pub artist: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Track {
    pub id: i64,
    pub title: String,
    /// As one line, and each of them.
    pub artist: String,
    pub credits: Vec<Credit>,
    pub album: Option<u32>,
    pub genre: Option<u32>,
    pub year: Option<i32>,
    pub number: Option<u32>,
    pub disc: Option<u32>,
    pub ms: u32,
    /// "FLAC · 24-bit · 96 kHz · 2116 kbps"
    pub quality: String,
    pub size: u64,
    /// In the music folder, as on the computer.
    pub path: String,
    pub picture: Option<u32>,
    pub place: Place,
    pub plays: u32,
    /// Unix ms.
    pub played_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Album {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub by: Option<u32>,
    pub year: Option<i32>,
    pub tracks: Vec<u32>,
    pub picture: Option<u32>,
    /// "FLAC 24/96"
    pub quality: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Artist {
    pub id: i64,
    pub name: String,
    /// The most played first.
    pub tracks: Vec<u32>,
    pub albums: Vec<u32>,
    pub appears_on: Vec<u32>,
    /// A photo, or else the cover of an album.
    pub picture: Option<u32>,
    pub photo: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Genre {
    pub id: i64,
    pub name: String,
    pub tracks: Vec<u32>,
    /// Those with the most tracks in it first.
    pub artists: Vec<u32>,
    pub pictures: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Entry {
    /// `None`: a song that isn't in the library.
    pub track: Option<u32>,
    pub location: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Playlist {
    pub id: i64,
    pub title: String,
    pub entries: Vec<Entry>,
    /// Its own cover.
    pub cover: Option<u32>,
    /// Up to four of its songs' covers.
    pub pictures: Vec<u32>,
}

/// A list in some order, with the letters to jump to: each with the place where it begins.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct Order {
    pub items: Vec<u32>,
    pub letters: Vec<Letter>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Letter {
    pub letter: String,
    pub at: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Books {
    /// The folder of the covers.
    pub art: String,
    pub pictures: Vec<Picture>,
    /// By album artist, album and number.
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub genres: Vec<Genre>,
    /// By title.
    pub playlists: Vec<Playlist>,
    /// Ids, the newest like first.
    pub liked: Vec<i64>,

    pub tracks_by_title: Order,
    pub tracks_by_artist: Order,
    pub tracks_by_added: Order,
    pub tracks_by_plays: Order,
    pub albums_by_artist: Order,
    pub albums_by_title: Order,
    pub albums_by_year: Order,
    pub albums_by_added: Order,
    pub artists_by_name: Order,
    /// The biggest first.
    pub genres_by_size: Order,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Top {
    Track { at: u32 },
    Album { at: u32 },
    Artist { at: u32 },
    Genre { at: u32 },
    Playlist { at: u32 },
}

/// What a search found, the best first.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Hits {
    pub top: Option<Top>,
    pub tracks: Vec<u32>,
    pub albums: Vec<u32>,
    pub artists: Vec<u32>,
    pub genres: Vec<u32>,
    pub playlists: Vec<u32>,
}

/// Enough of each for a screen that nobody scrolls to its end.
const MOST: usize = 200;

#[derive(uniffi::Object)]
pub struct Shelf {
    store: Mutex<Store<u32>>,
    pictures: Vec<Picture>,
    photos: HashMap<i64, u32>,
    places: HashMap<i64, bool>,
    liked: Vec<i64>,
    art: String,
}

/// Every picture once, by its place in the list.
struct Pictures<'a> {
    phone: &'a Phone,
    all: Vec<Picture>,
}

impl Pictures<'_> {
    fn add(&mut self, key: String, tint: Option<String>, accent: Option<String>) -> u32 {
        self.all.push(Picture { key, tint, accent });
        small(self.all.len() - 1)
    }
}

impl Covers for Pictures<'_> {
    type Art = u32;
    type Id = u32;

    fn cover(&mut self, hash: &str, tint: Option<String>, accent: Option<String>) -> u32 {
        self.add(hash.to_string(), tint, accent)
    }

    fn of_playlist(&mut self, custom: Option<&str>, _list: &Path) -> Option<u32> {
        let p = self.phone.playlist_cover(custom?);
        p.is_file().then(|| self.add(p.to_string_lossy().into_owned(), None, None))
    }

    fn id(art: &u32) -> u32 {
        *art
    }
}

fn each(v: &[usize]) -> Vec<u32> {
    v.iter().map(|&i| small(i)).collect()
}

/// With the letters each item comes under.
fn order(items: Vec<usize>, name: Option<&dyn Fn(usize) -> String>) -> Order {
    let mut letters: Vec<Letter> = Vec::new();
    for (at, &i) in items.iter().enumerate() {
        let Some(name) = name else { break };
        let first = name(i).chars().next().filter(char::is_ascii_alphabetic).map_or('#', |c| c.to_ascii_uppercase()).to_string();
        // (Signs come before and after the letters. Only the first place counts.)
        if !letters.iter().any(|l| l.letter == first) {
            letters.push(Letter { letter: first, at: small(at) });
        }
    }
    Order { items: each(&items), letters }
}

impl Shelf {
    /// `None` before the first sync.
    pub(crate) fn of(phone: &Phone) -> anyhow::Result<Option<Shelf>> {
        let Some(lib) = phone.library() else { return Ok(None) };
        let mut p = Pictures { phone, all: Vec::new() };
        let store = Store::load(&lib, &mut p)?;
        let c = lib.reader()?;
        let mut known: HashMap<String, u32> = p.all.iter().enumerate().map(|(i, p)| (p.key.clone(), small(i))).collect();
        let mut photos = HashMap::new();
        for r in Library::artist_images(&c)? {
            let Some(h) = r.hash else { continue };
            let i = *known.entry(h.clone()).or_insert_with(|| p.add(h, r.tint, r.accent));
            photos.insert(r.artist_id, i);
        }
        let mut liked = Library::likes_in_order(&c)?;
        liked.reverse();
        // (A like stays with a song that isn't in the library any more; there is nothing to show of it.)
        let there: std::collections::HashSet<i64> = store.tracks.iter().map(|t| t.id).collect();
        liked.retain(|id| there.contains(id));
        let art = lib.paths().cache.join("art").to_string_lossy().into_owned();
        Ok(Some(Shelf { store: Mutex::new(store), pictures: p.all, photos, places: phone.copied()?, liked, art }))
    }
}

#[uniffi::export]
impl Shelf {
    pub fn books(&self) -> Books {
        let s = lock(&self.store);
        let ix = |id: &i64| s.artist_ix.get(id).map(|&i| small(i));
        let tracks: Vec<Track> = s
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| Track {
                id: t.id,
                title: t.title.clone(),
                artist: artists(&t.artist),
                credits: t.credits.iter().map(|(id, name)| Credit { name: name.clone(), artist: ix(id) }).collect(),
                album: t.album.map(small),
                genre: t.genre.map(small),
                year: t.year,
                number: t.track_no,
                disc: t.disc_no,
                ms: (t.duration * 1000.0).round() as u32,
                quality: t.quality(),
                size: t.size,
                path: t.rel.clone(),
                picture: t.art,
                place: match self.places.get(&t.id) {
                    Some(true) => Place::Here,
                    Some(false) => Place::Gone,
                    None => Place::Away,
                },
                plays: u32::try_from(s.plays(i)).unwrap_or(0),
                played_at: s.last_played(i),
            })
            .collect();
        let albums: Vec<Album> = s
            .albums
            .iter()
            .map(|a| Album {
                id: a.id,
                title: a.title.clone(),
                artist: artists(&a.artist),
                by: a.artist_id.as_ref().and_then(ix),
                year: a.year,
                tracks: each(&a.tracks),
                picture: a.art,
                quality: s.badge(&a.tracks),
            })
            .collect();
        let people = (0..s.artists.len())
            .map(|i| {
                let a = &s.artists[i];
                let photo = self.photos.get(&a.id).copied();
                Artist {
                    id: a.id,
                    name: a.name.clone(),
                    tracks: each(&s.top_tracks(i)),
                    albums: each(&a.albums),
                    appears_on: each(&a.appears_on),
                    picture: photo.or(a.art),
                    photo: photo.is_some(),
                }
            })
            .collect();
        let genres = s
            .genres
            .iter()
            .map(|g| {
                // Of each artist, how many songs, and the cover of one.
                let mut count: HashMap<usize, (usize, Option<u32>)> = HashMap::new();
                for &t in &g.tracks {
                    for x in s.tracks[t].credits.iter().filter_map(|(id, _)| s.artist_ix.get(id)) {
                        let c = count.entry(*x).or_default();
                        *c = (c.0 + 1, c.1.or(s.tracks[t].art));
                    }
                }
                let mut most: Vec<(usize, (usize, Option<u32>))> = count.into_iter().collect();
                most.sort_by_key(|&(x, (n, _))| (std::cmp::Reverse(n), x));
                // (Each from another artist: songs of one album can carry their own copies of its cover.)
                let mut pictures = Vec::new();
                for p in most.iter().filter_map(|m| m.1.1) {
                    if pictures.len() < 4 && !pictures.contains(&p) {
                        pictures.push(p);
                    }
                }
                let most: Vec<usize> = most.into_iter().map(|m| m.0).collect();
                Genre { id: g.id, name: g.name.clone(), tracks: each(&g.tracks), artists: each(&most), pictures }
            })
            .collect();
        let playlists = s
            .playlists
            .iter()
            .map(|p| Playlist {
                id: p.id,
                title: p.title.clone(),
                entries: p.entries.iter().map(|e| Entry { track: e.track.map(small), location: e.location.clone() }).collect(),
                cover: p.cover,
                pictures: p.mosaic.clone(),
            })
            .collect();

        let all = || (0..s.tracks.len()).collect::<Vec<_>>();
        let (title, by) = (|i: usize| sort_key(&s.tracks[i].title), |i: usize| sort_key(&s.tracks[i].album_artist));
        let mut by_title = all();
        by_title.sort_by_cached_key(|&i| title(i));
        let mut added = all();
        added.sort_by_key(|&i| (std::cmp::Reverse(s.tracks[i].added_at), i));
        let mut plays = all();
        plays.retain(|&i| s.plays(i) > 0);
        plays.sort_by_key(|&i| (std::cmp::Reverse(s.plays(i)), std::cmp::Reverse(s.last_played(i)), i));
        let mut big: Vec<usize> = (0..s.genres.len()).filter(|&i| !s.genres[i].tracks.is_empty()).collect();
        big.sort_by_key(|&i| std::cmp::Reverse(s.genres[i].tracks.len()));
        let (album, album_by) = (|i: usize| sort_key(&s.albums[i].title), |i: usize| sort_key(&s.albums[i].artist));
        Books {
            art: self.art.clone(),
            pictures: self.pictures.clone(),
            tracks,
            albums,
            artists: people,
            genres,
            playlists,
            liked: self.liked.clone(),
            tracks_by_title: order(by_title, Some(&title)),
            tracks_by_artist: order(all(), Some(&by)),
            tracks_by_added: order(added, None),
            tracks_by_plays: order(plays, None),
            albums_by_artist: order(s.albums_by(AlbumOrder::Artist), Some(&album_by)),
            albums_by_title: order(s.albums_by(AlbumOrder::Title), Some(&album)),
            albums_by_year: order(s.albums_by(AlbumOrder::Year), None),
            albums_by_added: order(s.albums_by(AlbumOrder::Added), None),
            artists_by_name: order(s.artists_by_name(), Some(&|i| sort_key(&s.artists[i].name))),
            genres_by_size: order(big, None),
        }
    }

    pub fn search(&self, query: String) -> Hits {
        let s = lock(&self.store);
        let h = search::search(&s, &query);
        let some = |v: &[usize]| each(&v[..v.len().min(MOST)]);
        Hits {
            top: h.top.map(|t| match t {
                search::Top::Track(i) => Top::Track { at: small(i) },
                search::Top::Album(i) => Top::Album { at: small(i) },
                search::Top::Artist(i) => Top::Artist { at: small(i) },
                search::Top::Genre(i) => Top::Genre { at: small(i) },
                search::Top::Playlist(i) => Top::Playlist { at: small(i) },
            }),
            tracks: some(&h.tracks),
            albums: some(&h.albums),
            artists: some(&h.artists),
            genres: some(&h.genres),
            playlists: some(&h.playlists),
        }
    }
}

/// What is done to the library here. It goes to the computer with the next sync.
#[uniffi::export]
impl Core {
    /// `None` before the first sync.
    pub fn shelf(&self) -> Result<Option<std::sync::Arc<Shelf>>, CoreError> {
        Ok(Shelf::of(&self.phone)?.map(std::sync::Arc::new))
    }

    pub fn like(&self, track: i64, on: bool) -> Result<(), CoreError> {
        Ok(self.phone.set_like(track, on)?)
    }

    /// Its id.
    pub fn create_playlist(&self, title: String, tracks: Vec<i64>) -> Result<i64, CoreError> {
        Ok(self.phone.create_playlist(title.trim(), &tracks)?)
    }

    pub fn add_to_playlist(&self, id: i64, tracks: Vec<i64>) -> Result<(), CoreError> {
        Ok(self.phone.add_to_playlist(id, &tracks, None)?)
    }

    /// The entry at this place, if it is still the one that was seen there.
    pub fn remove_from_playlist(&self, id: i64, at: u32, location: String) -> Result<(), CoreError> {
        Ok(self.phone.remove_from_playlist(id, &[EntryRef { position: at as usize, location }])?)
    }

    pub fn rename_playlist(&self, id: i64, title: String) -> Result<(), CoreError> {
        Ok(self.phone.rename_playlist(id, title.trim())?)
    }

    pub fn delete_playlist(&self, id: i64) -> Result<(), CoreError> {
        Ok(self.phone.delete_playlist(id)?)
    }
}
