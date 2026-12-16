//! Radio sessions (docs/design.md, Radio and similar tracks): start from a track, a selection, an album, artist, genre,
//! playlist or mood; five tracks are always lined up, topped up as they play. After a skip,
//! the suggestions not reached yet are made again, to steer away.
//!
//! The context id names the seed ("radio:album:42"), so a radio restored with the saved queue
//! after a restart carries on.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vinile_analysis::Mood;
use vinile_playback::engine::Command;
use vinile_playback::queue::Repeat;
use vinile_radio::{Radio, TrackMeta, Weights};

use crate::app::App;
use crate::store::Store;

const AHEAD: usize = 5;
/// Tracks played this long ago or less aren't picked again.
const RECENTLY: Duration = Duration::from_secs(48 * 3600);
/// Tracks of a mood radio's seed (the strongest of that mood).
const MOOD_SEED: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub enum Seed {
    /// One or more tracks (library ids).
    Tracks(Vec<i64>),
    Album(i64),
    Artist(i64),
    Genre(i64),
    Playlist(i64),
    Mood(Mood),
}

impl Seed {
    pub fn context(&self) -> String {
        match self {
            Seed::Tracks(t) if t.len() == 1 => format!("radio:track:{}", t[0]),
            Seed::Tracks(t) => format!("radio:tracks:{}", t.iter().take(50).map(|i| i.to_string()).collect::<Vec<_>>().join(",")),
            Seed::Album(i) => format!("radio:album:{i}"),
            Seed::Artist(i) => format!("radio:artist:{i}"),
            Seed::Genre(i) => format!("radio:genre:{i}"),
            Seed::Playlist(i) => format!("radio:playlist:{i}"),
            Seed::Mood(m) => format!("radio:mood:{}", m.id()),
        }
    }

    pub fn parse(context: &str) -> Option<Seed> {
        let rest = context.strip_prefix("radio:")?;
        let (kind, arg) = rest.split_once(':')?;
        let id = || arg.parse::<i64>().ok();
        Some(match kind {
            "track" => Seed::Tracks(vec![id()?]),
            "tracks" => Seed::Tracks(arg.split(',').filter_map(|s| s.parse().ok()).collect()),
            "album" => Seed::Album(id()?),
            "artist" => Seed::Artist(id()?),
            "genre" => Seed::Genre(id()?),
            "playlist" => Seed::Playlist(id()?),
            "mood" => Seed::Mood(Mood::from_id(arg)?),
            _ => return None,
        })
    }

    /// "Thief radio", "Radiohead radio", "Happy radio".
    pub fn title(&self, s: &Store) -> String {
        let name = match self {
            Seed::Tracks(t) if t.len() == 1 => s.track_ix.get(&t[0]).map(|&i| s.tracks[i].title.clone()),
            Seed::Tracks(t) => s.track_ix.get(&t[0]).map(|&i| format!("{} and more", s.tracks[i].title)),
            Seed::Album(i) => s.album_ix.get(i).map(|&a| s.albums[a].title.clone()),
            Seed::Artist(i) => s.artist_ix.get(i).map(|&a| s.artists[a].name.clone()),
            Seed::Genre(i) => s.genre_ix.get(i).map(|&g| s.genres[g].name.clone()),
            Seed::Playlist(i) => s.playlist_ix.get(i).map(|&p| s.playlists[p].title.clone()),
            Seed::Mood(m) => Some(m.name().to_string()),
        };
        format!("{} radio", name.unwrap_or_else(|| "Your".into()))
    }

    /// The library card it came from (for Recents), if any.
    pub fn card(&self, s: &Store) -> Option<(crate::cards::CardKind, usize)> {
        use crate::cards::CardKind;
        match self {
            Seed::Tracks(t) => s.track_ix.get(t.first()?).and_then(|&i| s.tracks[i].album).map(|a| (CardKind::Album, a)),
            Seed::Album(i) => s.album_ix.get(i).map(|&a| (CardKind::Album, a)),
            Seed::Artist(i) => s.artist_ix.get(i).map(|&a| (CardKind::Artist, a)),
            Seed::Genre(i) => s.genre_ix.get(i).map(|&g| (CardKind::Genre, g)),
            Seed::Playlist(i) => s.playlist_ix.get(i).map(|&p| (CardKind::Playlist, p)),
            Seed::Mood(_) => None,
        }
    }
}

pub struct Session {
    context: String,
    radio: Radio,
    /// This session's tracks, oldest first (the playing one last).
    history: Vec<i64>,
    /// Played lately (left out), read when the session starts.
    recent: HashSet<i64>,
}

/// "song title|first artist" without version marks, so two versions of a song are one song.
pub fn song_key(title: &str, artist: &str) -> String {
    let mut t = title.to_string();
    for (open, close) in [('(', ')'), ('[', ']')] {
        while let (Some(a), Some(b)) = (t.find(open), t.rfind(close)) {
            if b <= a {
                break;
            }
            t.replace_range(a..=b, " ");
        }
    }
    if let Some(i) = t.find(" - ") {
        t.truncate(i);
    }
    let first_artist = artist.split(';').next().unwrap_or("");
    format!("{}|{}", crate::search::fold(&t), crate::search::fold(first_artist))
}

impl App {
    /// Is there anything analysed to make a radio from?
    pub fn radio_available(&self) -> bool {
        self.sound.borrow().as_ref().is_some_and(|s| !s.index.is_empty())
    }

    pub(crate) fn radio_weights(&self) -> Weights {
        let st = self.settings.borrow();
        Weights { smooth: st.radio_smooth, mood: st.radio_mood, temperature: st.radio_variety, ..Weights::default() }
    }

    /// The library ids a seed stands for.
    fn seed_tracks(&self, seed: &Seed) -> Vec<i64> {
        let s = self.store();
        let ids = |ix: &[usize]| ix.iter().map(|&i| s.tracks[i].id).collect::<Vec<_>>();
        match seed {
            Seed::Tracks(t) => t.clone(),
            Seed::Album(i) => s.album_ix.get(i).map(|&a| ids(&s.albums[a].tracks)).unwrap_or_default(),
            Seed::Artist(i) => s.artist_ix.get(i).map(|&a| ids(&s.artists[a].tracks)).unwrap_or_default(),
            Seed::Genre(i) => s.genre_ix.get(i).map(|&g| ids(&s.genres[g].tracks)).unwrap_or_default(),
            Seed::Playlist(i) => s.playlist_ix.get(i).map(|&p| ids(&s.playlists[p].tracks())).unwrap_or_default(),
            Seed::Mood(m) => self.mood_tracks(*m, MOOD_SEED),
        }
    }

    /// The tracks most strongly of `mood` (and not marked "not this mood"), strongest first.
    pub fn mood_tracks(&self, mood: Mood, n: usize) -> Vec<i64> {
        let sound = self.sound.borrow();
        let Some(sound) = sound.as_ref() else { return Vec::new() };
        let excluded = self.mood_exclusions.borrow();
        let mut v: Vec<(i64, f32)> = sound
            .index
            .ids()
            .iter()
            .filter(|id| !excluded.contains(&(**id, mood)))
            .filter_map(|id| Some((*id, sound.index.moods(*id)?[mood.ix()])))
            .filter(|(_, p)| *p >= 0.5)
            .collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v.truncate(n);
        v.into_iter().map(|(id, _)| id).collect()
    }

    fn recently_played(&self) -> HashSet<i64> {
        let since = SystemTime::now().checked_sub(RECENTLY).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
        self.lib.reader().ok().and_then(|c| vinile_library::Library::played_since(&c, since).ok()).unwrap_or_default()
    }

    fn track_meta(&self, id: i64) -> TrackMeta {
        let s = self.store();
        let Some(&i) = s.track_ix.get(&id) else { return TrackMeta::default() };
        let t = &s.tracks[i];
        TrackMeta {
            artists: t.credits.iter().map(|c| c.0).collect(),
            album: t.album.map(|a| s.albums[a].id),
            song_key: song_key(&t.title, &t.artist),
        }
    }

    /// Start a radio and play it.
    pub fn start_radio(self: &Rc<Self>, seed: Seed) {
        let seeds = self.seed_tracks(&seed);
        let context = seed.context();
        let session = {
            let sound = self.sound.borrow();
            let Some(sound) = sound.as_ref() else {
                self.toast("Radio needs audio analysis: turn it on in Settings → Analysis");
                return;
            };
            let rng = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
            let Some(mut radio) = Radio::new(&sound.index, &seeds, rng) else {
                self.toast("Not analysed yet: radio for this starts once analysis reaches it");
                return;
            };
            let recent = self.recently_played();
            let Some(first) = radio.first_track(&recent) else { return };
            let history = vec![first];
            let w = self.radio_weights();
            let next = radio.upcoming(&sound.index, &history, &recent, &|t| self.track_meta(t), AHEAD, &w);
            (Session { context: context.clone(), radio, history, recent }, next)
        };
        let (session, next) = session;
        let ids: Vec<i64> = std::iter::once(session.history[0]).chain(next).collect();
        *self.radio.borrow_mut() = Some(session);
        let s = self.store();
        let tracks: Vec<usize> = ids.iter().filter_map(|id| s.track_ix.get(id).copied()).collect();
        drop(s);
        self.play(&context, &tracks, 0, false);
    }

    /// The player moved to `track_id` while a radio plays: line up the next ones.
    pub fn radio_track_changed(self: &Rc<Self>, track_id: i64) {
        let Some(context) = self.playing_context().filter(|c| c.starts_with("radio:")) else {
            // Keep a radio lined up to follow the queue (autoplay).
            let then = self.player().player.queue().then().map(|t| t.0.to_string());
            if self.radio.borrow().as_ref().is_none_or(|s| Some(&s.context) != then.as_ref()) {
                self.radio.borrow_mut().take();
            }
            return;
        };
        let stale = self.radio.borrow().as_ref().is_none_or(|s| s.context != context);
        // The first track of a radio just started: its next five are lined up already.
        if !stale && self.radio.borrow().as_ref().is_some_and(|s| s.history == [track_id]) {
            return;
        }
        if stale {
            // A radio restored from the saved queue (or the library reloaded): pick it up again.
            let Some(seed) = Seed::parse(&context) else { return };
            let seeds = self.seed_tracks(&seed);
            let sound = self.sound.borrow();
            let Some(radio) = sound.as_ref().and_then(|s| Radio::new(&s.index, &seeds, track_id as u64)) else { return };
            drop(sound);
            let history: Vec<i64> = self.player().queue_played_ids();
            *self.radio.borrow_mut() = Some(Session { context, radio, history, recent: self.recently_played() });
        }
        if let Some(s) = self.radio.borrow_mut().as_mut()
            && s.history.last() != Some(&track_id)
        {
            s.history.retain(|t| *t != track_id);
            s.history.push(track_id);
        }
        self.radio_top_up();
    }

    /// A radio track was skipped: steer away from it.
    pub fn radio_skipped(self: &Rc<Self>, track_id: i64) {
        let sound = self.sound.borrow().clone();
        let Some(sound) = sound else { return };
        let mut r = self.radio.borrow_mut();
        let Some(s) = r.as_mut() else { return };
        if !s.history.contains(&track_id) {
            return;
        }
        s.radio.skipped(&sound.index, track_id);
        drop(r);
        self.radio_fill();
    }

    /// A track was liked while a radio plays: steer toward it.
    pub fn radio_liked(&self, track_id: i64) {
        let sound = self.sound.borrow().clone();
        if let (Some(sound), Some(s)) = (sound, self.radio.borrow_mut().as_mut())
            && s.history.contains(&track_id)
        {
            s.radio.liked(&sound.index, track_id);
        }
    }

    /// Autoplay: once nothing more is to come from the context, line up a radio of it to play
    /// after the last track (gapless, like any next track). Called on every queue change.
    pub fn autoplay_check(self: &Rc<Self>) {
        let (ctx, has_then, left, repeat) = {
            let p = self.player();
            let q = p.player.queue();
            (q.current().and(q.context_id.clone()), q.then().is_some(), q.upcoming_len(), q.repeat())
        };
        if !self.settings.borrow().autoplay {
            if has_then {
                self.player().send(Command::SetThen(None));
            }
            return;
        }
        let Some(ctx) = ctx else { return };
        if has_then || left > 0 || repeat != Repeat::Off || ctx.starts_with("radio:") || !self.radio_available() {
            return;
        }
        let (played, context_ids, up_next) = {
            let p = self.player();
            let q = p.player.queue();
            (
                q.earlier().into_iter().chain(q.current()).map(|i| i.track_id).collect::<Vec<_>>(),
                q.context_items().iter().map(|i| i.track_id).collect::<HashSet<_>>(),
                q.up_next().map(|i| i.track_id).collect::<HashSet<_>>(),
            )
        };
        let seed = match ctx.split_once(':').map(|(k, a)| (k, a, a.parse::<i64>().ok())) {
            Some(("album", _, Some(i))) => Seed::Album(i),
            Some(("artist", _, Some(i))) => Seed::Artist(i),
            Some(("genre", _, Some(i))) => Seed::Genre(i),
            Some(("playlist", _, Some(i))) => Seed::Playlist(i),
            Some(("mix", id, _)) => {
                let set = self.current_mixes();
                match set.get(id) {
                    Some(m) => crate::mixes::radio_seed(&self.store(), &set.mixes[m]),
                    None => Seed::Tracks(played.iter().rev().take(25).copied().collect()),
                }
            }
            // Search results, the library, similar tracks…: what was played from them.
            _ => Seed::Tracks(played.iter().rev().take(25).copied().collect()),
        };
        let seeds = self.seed_tracks(&seed);
        let (session, next) = {
            let sound = self.sound.borrow();
            let Some(sound) = sound.as_ref() else { return };
            let rng = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
            let Some(mut radio) = Radio::new(&sound.index, &seeds, rng) else { return };
            // Something new: not what this context has, nor anything queued or played lately.
            let mut exclude = self.recently_played();
            exclude.extend(context_ids);
            exclude.extend(up_next);
            // It carries on from the last tracks played (flow, artists not repeated).
            let history: Vec<i64> = played.iter().rev().take(10).rev().copied().collect();
            let w = self.radio_weights();
            let next = radio.upcoming(&sound.index, &history, &exclude, &|t| self.track_meta(t), AHEAD + 1, &w);
            let Some(&first) = next.first() else { return };
            (Session { context: seed.context(), radio, history: vec![first], recent: exclude }, next)
        };
        let context = session.context.clone();
        *self.radio.borrow_mut() = Some(session);
        let s = self.store();
        let tracks: Vec<usize> = next.iter().filter_map(|id| s.track_ix.get(id).copied()).collect();
        drop(s);
        let items = self.items(&tracks);
        self.player().send(Command::SetThen(Some((context, items))));
    }

    /// Keep five lined up: what the radio already suggested stays in the queue as shown (it
    /// only gets more at the end).
    fn radio_top_up(self: &Rc<Self>) {
        let (upcoming, up_next): (Vec<i64>, HashSet<i64>) = {
            let p = self.player();
            let q = p.player.queue();
            (q.context_upcoming(usize::MAX).iter().map(|i| i.track_id).collect(), q.up_next().map(|i| i.track_id).collect())
        };
        if upcoming.len() >= AHEAD {
            return;
        }
        let sound = self.sound.borrow().clone();
        let Some(sound) = sound else { return };
        let w = self.radio_weights();
        let next = {
            let mut r = self.radio.borrow_mut();
            let Some(s) = r.as_mut() else { return };
            // It carries on from the last of what is lined up.
            let history: Vec<i64> = s.history.iter().chain(&upcoming).copied().collect();
            let mut exclude: HashSet<i64> = s.recent.union(&up_next).copied().collect();
            exclude.extend(&upcoming);
            s.radio.upcoming(&sound.index, &history, &exclude, &|t| self.track_meta(t), AHEAD - upcoming.len(), &w)
        };
        if next.is_empty() {
            return;
        }
        let s = self.store();
        let tracks: Vec<usize> = next.iter().filter_map(|id| s.track_ix.get(id).copied()).collect();
        drop(s);
        let items = self.items(&tracks);
        self.player().send(Command::ExtendContext(items));
    }

    /// After a skip: make the next five again, steered away from it (what it already got to
    /// stays), and hand them to the player.
    fn radio_fill(self: &Rc<Self>) {
        let sound = self.sound.borrow().clone();
        let Some(sound) = sound else { return };
        let w = self.radio_weights();
        let up_next: HashSet<i64> = self.player().up_next_ids().into_iter().collect();
        let next = {
            let mut r = self.radio.borrow_mut();
            let Some(s) = r.as_mut() else { return };
            let exclude: HashSet<i64> = s.recent.union(&up_next).copied().collect();
            s.radio.upcoming(&sound.index, &s.history, &exclude, &|t| self.track_meta(t), AHEAD, &w)
        };
        if next.is_empty() {
            return;
        }
        let s = self.store();
        let tracks: Vec<usize> = next.iter().filter_map(|id| s.track_ix.get(id).copied()).collect();
        drop(s);
        let items = self.items(&tracks);
        self.player().send(Command::SetContextUpcoming(items));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_round_trip_through_the_context() {
        for s in [Seed::Tracks(vec![4]), Seed::Tracks(vec![1, 2, 3]), Seed::Album(5), Seed::Artist(6), Seed::Genre(7), Seed::Playlist(8), Seed::Mood(Mood::Relaxed)] {
            assert_eq!(Seed::parse(&s.context()), Some(s.clone()));
        }
        assert_eq!(Seed::parse("album:4"), None);
    }

    #[test]
    fn versions_of_a_song_share_a_key() {
        let k = song_key("Venus as a Boy", "Björk");
        assert_eq!(song_key("Venus as a Boy (Remastered 2009)", "Bjork"), k);
        assert_eq!(song_key("Venus as a Boy - Live", "Björk; Someone"), k);
        assert_ne!(song_key("Venus as a Girl", "Björk"), k);
    }
}
