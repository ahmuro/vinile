//! Finding the tracks of another library in this one (a backup, a paired phone): row ids mean
//! nothing outside the database they come from, so a track goes with what identifies it anywhere,
//! and an album, artist, genre or playlist with its key.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::model::norm;

/// A track of the other library, with its id there and what it can be found by.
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

/// Ids there with the key that says what each is.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Ids {
    /// (id, album key)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub albums: Vec<(i64, String)>,
    /// (id, normalised name)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artists: Vec<(i64, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<(i64, String)>,
    /// (id, path relative to the music folder); between paired devices, its permanent id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub playlists: Vec<(i64, String)>,
}

/// These tracks (every one for `None`) as another library can find them, by id.
pub fn tracks_out(c: &Connection, wanted: Option<&HashSet<i64>>) -> rusqlite::Result<Vec<TrackOut>> {
    const SELECT: &str = "SELECT t.id, t.audio_id, t.mb_recording_id, t.path, t.artist_display, t.title, COALESCE(a.title, ''),
                t.duration_ms, t.album_id, (SELECT artist_id FROM track_artists WHERE track_id = t.id AND position = 0), t.genre_id
         FROM tracks t LEFT JOIN albums a ON a.id = t.album_id";
    let row = |r: &rusqlite::Row| {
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
    };
    // A few are looked up one by one; many, in one pass.
    let mut out: Vec<TrackOut> = match wanted {
        Some(ids) if ids.len() < 200 => {
            let mut q = c.prepare_cached(&format!("{SELECT} WHERE t.id = ?1"))?;
            let mut v = Vec::new();
            for id in ids {
                v.extend(q.query_map([id], row)?.collect::<Result<Vec<_>, _>>()?);
            }
            v
        }
        _ => {
            let mut q = c.prepare(SELECT)?;
            q.query_map([], row)?.filter(|t| t.as_ref().map_or(true, |t| wanted.is_none_or(|w| w.contains(&t.id)))).collect::<Result<_, _>>()?
        }
    };
    out.sort_by_key(|t| t.id);
    Ok(out)
}

/// The tracks here, by everything one of another library may be found by.
pub struct Matcher {
    by_file: HashMap<(String, String), i64>,
    by_audio: HashMap<String, i64>,
    by_mbid: HashMap<String, i64>,
    by_path: HashMap<String, i64>,
    by_name: HashMap<(String, String), Vec<(i64, i64)>>,
    replaced_audio: HashMap<String, i64>,
    replaced_path: HashMap<String, i64>,
}

impl Matcher {
    pub fn new(c: &Connection) -> rusqlite::Result<Matcher> {
        struct Here {
            id: i64,
            audio: Option<String>,
            mbid: Option<String>,
            path: String,
            name: (String, String),
            dur: i64,
        }
        // Present files first, so a vanished copy is the last resort.
        let mut q = c.prepare("SELECT id, audio_id, mb_recording_id, path, artist_display, title, duration_ms FROM tracks ORDER BY missing_since IS NOT NULL, id")?;
        let here = q.query_map([], |r| {
            Ok(Here {
                id: r.get(0)?,
                audio: r.get(1)?,
                mbid: r.get::<_, Option<String>>(2)?.filter(|s| !s.is_empty()),
                path: r.get(3)?,
                name: (norm(&r.get::<_, String>(4)?), norm(&r.get::<_, String>(5)?)),
                dur: r.get(6)?,
            })
        })?;
        let mut m = Matcher {
            by_file: HashMap::new(),
            by_audio: HashMap::new(),
            by_mbid: HashMap::new(),
            by_path: HashMap::new(),
            by_name: HashMap::new(),
            replaced_audio: HashMap::new(),
            replaced_path: HashMap::new(),
        };
        for h in here {
            let h = h?;
            if let Some(a) = h.audio {
                m.by_file.entry((a.clone(), h.path.clone())).or_insert(h.id);
                m.by_audio.entry(a).or_insert(h.id);
            }
            if let Some(b) = h.mbid {
                m.by_mbid.entry(b).or_insert(h.id);
            }
            m.by_path.entry(h.path).or_insert(h.id);
            m.by_name.entry(h.name).or_default().push((h.id, h.dur));
        }
        // Files replaced by a new version since: their old audio and path still lead to the track.
        let mut q = c.prepare(
            "SELECT old_audio_id, old_path, track_id FROM replacements WHERE undone_at IS NULL AND track_id IN (SELECT id FROM tracks) ORDER BY at",
        )?;
        for row in q.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))? {
            let (a, p, t) = row?;
            if let Some(a) = a {
                m.replaced_audio.insert(a, t);
            }
            m.replaced_path.insert(p, t);
        }
        Ok(m)
    }

    /// The same track here: the same file (audio and path: two copies of one song stay apart),
    /// then the same audio, MusicBrainz id, path, or artist and title with about the same length.
    pub fn find(&self, t: &TrackOut) -> Option<i64> {
        let audio = t.audio_id.as_ref();
        audio
            .and_then(|a| self.by_file.get(&(a.clone(), t.path.clone())))
            .or_else(|| audio.and_then(|a| self.by_audio.get(a).or_else(|| self.replaced_audio.get(a))))
            .or_else(|| t.mbid.as_ref().filter(|m| !m.is_empty()).and_then(|m| self.by_mbid.get(m)))
            .or_else(|| self.by_path.get(&t.path).or_else(|| self.replaced_path.get(&t.path)))
            .copied()
            .or_else(|| {
                let same = self.by_name.get(&(norm(&t.artist), norm(&t.title)))?;
                same.iter().find(|(_, d)| (d - t.duration_ms).abs() <= 2000).map(|x| x.0)
            })
    }

    /// Ids there → ids here, for those found.
    pub fn map(&self, tracks: &[TrackOut]) -> HashMap<i64, i64> {
        tracks.iter().filter_map(|t| Some((t.id, self.find(t)?))).collect()
    }
}

pub(crate) fn ids_of(s: &str) -> Vec<i64> {
    s.split(',').filter_map(|t| t.trim().parse().ok()).collect()
}

pub(crate) fn ids_text(ids: &[i64]) -> String {
    ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
}

/// Track ids inside a context string ("radio:track:12", "similar:12", "radio:tracks:1,2").
pub fn context_tracks(ctx: &str) -> Vec<i64> {
    let p: Vec<&str> = ctx.split(':').collect();
    match p.as_slice() {
        ["radio", "track", id] | ["similar", id] => ids_of(id),
        ["radio", "tracks", list] => ids_of(list),
        _ => Vec::new(),
    }
}

/// The album, artist, genre or playlist a context names ("album:42", "radio:genre:3").
pub fn context_item(ctx: &str) -> Option<(&str, i64)> {
    let p: Vec<&str> = ctx.split(':').collect();
    match p.as_slice() {
        [kind @ ("album" | "artist" | "genre" | "playlist"), id] | ["radio", kind @ ("album" | "artist" | "genre" | "playlist"), id] | ["mix", kind @ "genre", id] => {
            Some((kind, id.parse().ok()?))
        }
        _ => None,
    }
}

/// Moves ids from the other library to this one.
pub struct Maps<'a> {
    pub tracks: &'a HashMap<i64, i64>,
    pub albums: HashMap<i64, i64>,
    pub artists: HashMap<i64, i64>,
    pub genres: HashMap<i64, i64>,
    pub playlists: HashMap<i64, i64>,
}

impl<'a> Maps<'a> {
    /// `playlist_key`: the column of `playlists` that the ids' keys are in.
    pub fn new(c: &Connection, tracks: &'a HashMap<i64, i64>, ids: &Ids, playlist_key: &str) -> rusqlite::Result<Maps<'a>> {
        Ok(Maps {
            tracks,
            albums: id_map(c, "albums", "key", &ids.albums)?,
            artists: id_map(c, "artists", "norm", &ids.artists)?,
            genres: id_map(c, "genres", "norm", &ids.genres)?,
            playlists: id_map(c, "playlists", playlist_key, &ids.playlists)?,
        })
    }

    pub fn track(&self, id: i64) -> Option<i64> {
        self.tracks.get(&id).copied()
    }

    fn one(map: &HashMap<i64, i64>, id: &str) -> Option<i64> {
        id.parse::<i64>().ok().and_then(|i| map.get(&i).copied())
    }

    /// The same context with this library's ids; `None` when what it points at isn't here.
    pub fn context(&self, ctx: &str) -> Option<String> {
        let p: Vec<&str> = ctx.split(':').collect();
        let tracks = |list: &str| {
            let v: Vec<i64> = ids_of(list).into_iter().filter_map(|t| self.track(t)).collect();
            (!v.is_empty()).then(|| ids_text(&v))
        };
        let item = |kind: &str, id: &str| {
            let map = match kind {
                "album" => &self.albums,
                "artist" => &self.artists,
                "genre" => &self.genres,
                _ => &self.playlists,
            };
            Self::one(map, id)
        };
        match p.as_slice() {
            [kind @ ("album" | "artist" | "genre" | "playlist"), id] => item(kind, id).map(|n| format!("{kind}:{n}")),
            ["radio", kind @ ("album" | "artist" | "genre" | "playlist"), id] => item(kind, id).map(|n| format!("radio:{kind}:{n}")),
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
    pub(crate) fn mix_id(&self, id: &str) -> Option<String> {
        match id.split_once(':') {
            Some(("genre", g)) => Self::one(&self.genres, g).map(|n| format!("genre:{n}")),
            _ => Some(id.to_string()),
        }
    }
}

fn id_map(c: &Connection, table: &str, key: &str, theirs: &[(i64, String)]) -> rusqlite::Result<HashMap<i64, i64>> {
    let mut q = c.prepare_cached(&format!("SELECT id FROM {table} WHERE {key} = ?1"))?;
    let mut map = HashMap::new();
    for (id, k) in theirs {
        let mut rows = q.query([k])?;
        if let Some(r) = rows.next()? {
            map.insert(*id, r.get(0)?);
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_context_says_what_it_names() {
        assert_eq!(context_item("album:5"), Some(("album", 5)));
        assert_eq!(context_item("radio:playlist:7"), Some(("playlist", 7)));
        assert_eq!(context_item("mix:genre:9"), Some(("genre", 9)));
        assert_eq!(context_item("mix:daily:2"), None);
        assert_eq!(context_item("library:liked"), None);
        assert_eq!(context_tracks("radio:tracks:1,2"), [1, 2]);
        assert!(context_tracks("album:5").is_empty());
    }
}
