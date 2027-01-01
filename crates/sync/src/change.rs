//! What was done on the phone, as it goes to the computer.
//!
//! Row ids in a change are those of the library it was made in; `refs` says what each of them
//! is, so it can be found in a library that numbers things differently.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use vinile_library::matching::{Ids, TrackOut, context_item, context_tracks, tracks_out};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Change {
    pub n: i64,
    /// When, by the phone's clock (unix ms).
    pub at: i64,
    /// When what it changes had last changed as the phone knew it, by the computer's clock. This
    /// came later, whatever the clocks say.
    #[serde(default)]
    pub after: i64,
    pub what: What,
    #[serde(default)]
    pub refs: Refs,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Refs {
    pub tracks: Vec<TrackOut>,
    pub ids: Ids,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum What {
    Play {
        track: i64,
        /// By the computer's clock as the phone knew it then: it tells plays apart, so it is
        /// settled once.
        started_at: i64,
        ms: i64,
        duration: Option<i64>,
        context: Option<String>,
        end: String,
    },
    Like {
        track: i64,
        liked: bool,
        /// Undo of an unlike: when it was first liked.
        since: Option<i64>,
    },
    Mood { track: i64, mood: String, excluded: bool },
    LyricsOffset { track: i64, ms: i64 },
    Resume { context: String, track: i64, position_ms: i64, finished: bool, shuffled: bool, heard: Vec<i64> },
    Forget { context: String },
    Playlist { uid: String, edit: Edit },
}

/// An edit of a playlist. Every one can be done twice with the same result as once.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Edit {
    Create { title: String, tracks: Vec<Added> },
    /// `None`: at the end.
    Add { tracks: Vec<Added>, at: Option<Spot> },
    Remove { entries: Vec<Item> },
    Move { entries: Vec<Item>, to: Option<Spot> },
    /// `from`: what it was called before.
    Rename { title: String, from: Name },
    /// With what it held, to tell whether the computer's has something else.
    Delete { title: String, entries: Vec<Item> },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Added {
    pub track: i64,
    /// How many times the playlist had it afterwards: with that many there already, it isn't
    /// added again.
    pub have: usize,
}

/// An entry of a playlist as the phone saw it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub position: usize,
    pub location: String,
    pub track: Option<i64>,
    /// When removed: how many of the same were left. With no more than that there, someone else
    /// took it out already.
    #[serde(default)]
    pub left: usize,
}

/// A place in a playlist, by the entries around it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Spot {
    pub before: Option<Item>,
    pub after: Option<Item>,
    pub at: usize,
}

/// What a playlist is called: its file, and the title in it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Name {
    pub path: String,
    pub title: String,
}

/// A playlist as the phone has it now, sent along with its edits: it comes back from this when
/// it was deleted on the computer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Head {
    /// As the changes name it.
    pub uid: String,
    pub name: Name,
    /// What it may still be called on the computer, the likeliest first: what it was before each
    /// rename the computer may not have had. (For a computer that doesn't know its uid any more.)
    pub was: Vec<Name>,
    /// Others on the phone with one of these titles.
    pub others: Vec<String>,
    pub entries: Vec<Item>,
    pub refs: Refs,
    /// The last of its changes that this includes.
    pub last: i64,
}

impl What {
    /// Changes with the same key replace one another: only the last is worth keeping.
    pub(crate) fn key(&self, refs: &Refs) -> Option<String> {
        let track = |id: &i64| {
            let t = refs.tracks.iter().find(|t| t.id == *id);
            t.map_or_else(|| format!("#{id}"), |t| format!("{}|{}", t.audio_id.as_deref().unwrap_or(""), t.path))
        };
        let context = |ctx: &str| match context_item(ctx) {
            Some((kind, id)) => {
                let keys = ids_list(&refs.ids, kind);
                let key = keys.iter().find(|(i, _)| *i == id).map_or("", |(_, k)| k.as_str());
                format!("resume|{}|{key}", ctx.trim_end_matches(|c: char| c.is_ascii_digit()))
            }
            None => format!("resume|{ctx}"),
        };
        match self {
            What::Like { track: t, .. } => Some(format!("like|{}", track(t))),
            What::Mood { track: t, mood, .. } => Some(format!("mood|{mood}|{}", track(t))),
            What::LyricsOffset { track: t, .. } => Some(format!("lyrics|{}", track(t))),
            What::Resume { context: c, .. } | What::Forget { context: c } => Some(context(c)),
            What::Play { .. } | What::Playlist { .. } => None,
        }
    }

    fn mentions(&self) -> (Vec<i64>, Option<&str>) {
        fn of(items: &[Item]) -> impl Iterator<Item = i64> + '_ {
            items.iter().filter_map(|i| i.track)
        }
        fn around(s: &Option<Spot>) -> Vec<i64> {
            s.iter().flat_map(|s| [&s.before, &s.after]).flatten().filter_map(|i| i.track).collect()
        }
        match self {
            What::Play { track, context, .. } => (vec![*track], context.as_deref()),
            What::Like { track, .. } | What::Mood { track, .. } | What::LyricsOffset { track, .. } => (vec![*track], None),
            What::Resume { context, track, heard, .. } => (heard.iter().copied().chain([*track]).collect(), Some(context)),
            What::Forget { context } => (Vec::new(), Some(context)),
            What::Playlist { edit, .. } => {
                let tracks = match edit {
                    Edit::Create { tracks, .. } => tracks.iter().map(|a| a.track).collect(),
                    Edit::Add { tracks, at } => tracks.iter().map(|a| a.track).chain(around(at)).collect(),
                    Edit::Remove { entries } | Edit::Delete { entries, .. } => of(entries).collect(),
                    Edit::Move { entries, to } => of(entries).chain(around(to)).collect(),
                    Edit::Rename { .. } => Vec::new(),
                };
                (tracks, None)
            }
        }
    }

    /// What the ids in it are, read from the library it was made in.
    pub(crate) fn refs(&self, c: &Connection) -> rusqlite::Result<Refs> {
        let (tracks, context) = self.mentions();
        refs(c, tracks, context)
    }
}

fn ids_list<'a>(ids: &'a Ids, kind: &str) -> &'a Vec<(i64, String)> {
    match kind {
        "album" => &ids.albums,
        "artist" => &ids.artists,
        "genre" => &ids.genres,
        _ => &ids.playlists,
    }
}

pub(crate) fn refs(c: &Connection, tracks: impl IntoIterator<Item = i64>, context: Option<&str>) -> rusqlite::Result<Refs> {
    let mut wanted: HashSet<i64> = tracks.into_iter().collect();
    let mut ids = Ids::default();
    if let Some(ctx) = context {
        wanted.extend(context_tracks(ctx));
        if let Some((kind, id)) = context_item(ctx) {
            let (sql, list) = match kind {
                "album" => ("SELECT key FROM albums WHERE id = ?1", &mut ids.albums),
                "artist" => ("SELECT norm FROM artists WHERE id = ?1", &mut ids.artists),
                "genre" => ("SELECT norm FROM genres WHERE id = ?1", &mut ids.genres),
                _ => ("SELECT uid FROM playlists WHERE id = ?1", &mut ids.playlists),
            };
            list.extend(c.query_row(sql, [id], |r| r.get::<_, String>(0)).optional()?.map(|key| (id, key)));
        }
    }
    let tracks = if wanted.is_empty() { Vec::new() } else { tracks_out(c, Some(&wanted))? };
    Ok(Refs { tracks, ids })
}
