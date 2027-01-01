//! Page builders. Every page is built fresh on navigation (the library snapshot is the
//! source of truth); Back restores the scroll position.

pub mod collections;
mod detail;
mod explore;
mod home;
pub mod insights;
pub mod listening;
mod recents;
mod search;
pub mod settings;
mod settings_analysis;
mod settings_backup;
pub(crate) mod settings_phone;
mod tabbed;

use std::rc::Rc;

pub use search::set_search;
pub use settings::{general_changed, set_tab, settings_changed};

use crate::app::{App, Page};
use crate::hero::PlayAction;
use crate::nav::Route;

pub fn build(app: &Rc<App>, r: &Route) -> Page {
    match r {
        Route::Home => home::build(app),
        Route::Search => search::build(app),
        Route::Recents => recents::build(app),
        Route::Insights => insights::build(app),
        Route::Settings => settings::build(app),
        Route::Tracks => collections::tracks(app),
        Route::Albums => collections::albums(app),
        Route::Artists => collections::artists(app),
        Route::Genres => collections::genres(app),
        Route::Explore => explore::build(app),
        Route::Mix(id) => detail::mix(app, id),
        Route::Album(id) => detail::album(app, *id),
        Route::Artist(id) => detail::artist(app, *id),
        Route::Genre(id) => detail::genre(app, *id),
        Route::Playlist(id) => detail::playlist(app, *id),
    }
}

/// "Play" / "Shuffle" for a fixed list of tracks.
pub fn play_fn(app: &Rc<App>, context: String, tracks: Vec<usize>) -> PlayAction {
    let a = Rc::downgrade(app);
    let c = context.clone();
    PlayAction {
        context: Rc::new(move || c.clone()),
        play: Rc::new(move |shuffle| {
            if let Some(app) = a.upgrade() {
                app.play(&context, &tracks, 0, shuffle);
            }
        }),
    }
}

/// The card for a queue context id ("album:42", "playlist:7"…); other contexts (the Tracks
/// page, search results) fall back to the track's album.
pub fn context_card(app: &App, store: &crate::store::Store, context: Option<&str>, track: Option<usize>) -> Option<(crate::cards::CardKind, usize)> {
    use crate::cards::CardKind;
    if let Some(id) = context.and_then(|c| c.strip_prefix("mix:"))
        && let Some(i) = app.current_mixes().get(id) {
            return Some((CardKind::Mix, i));
        }
    if let Some(seed) = context.and_then(crate::radio::Seed::parse) {
        return seed.card(store).or_else(|| track.and_then(|t| store.tracks[t].album).map(|a| (CardKind::Album, a)));
    }
    let parsed = context.and_then(|c| c.split_once(':')).and_then(|(k, id)| Some((k, id.parse::<i64>().ok()?)));
    let found = match parsed {
        Some(("album", id)) => store.album_ix.get(&id).map(|&i| (CardKind::Album, i)),
        Some(("playlist", id)) => store.playlist_ix.get(&id).map(|&i| (CardKind::Playlist, i)),
        Some(("artist", id)) => store.artist_ix.get(&id).map(|&i| (CardKind::Artist, i)),
        Some(("genre", id)) => store.genre_ix.get(&id).map(|&i| (CardKind::Genre, i)),
        _ => None,
    };
    found.or_else(|| track.and_then(|t| store.tracks[t].album).map(|a| (CardKind::Album, a)))
}
