//! The player bar's title leads to what is playing from: the album, playlist, mix, search…
//! that started playback, scrolled to the playing track. A radio (which has no page) opens
//! the queue, where its tracks are.

use std::rc::Rc;

use gtk::glib;

use crate::app::App;
use crate::nav::Route;

/// The page a queue context was started from, if it has one.
pub fn context_route(app: &App, context: &str) -> Option<Route> {
    let (kind, arg) = context.split_once(':').unwrap_or((context, ""));
    let id = arg.parse::<i64>().ok();
    let s = app.store();
    Some(match (kind, id) {
        ("album", Some(i)) if s.album_ix.contains_key(&i) => Route::Album(i),
        ("artist", Some(i)) if s.artist_ix.contains_key(&i) => Route::Artist(i),
        ("genre", Some(i)) if s.genre_ix.contains_key(&i) => Route::Genre(i),
        ("playlist", Some(i)) if s.playlist_ix.contains_key(&i) => Route::Playlist(i),
        ("mix", _) if app.current_mixes().get(arg).is_some() => Route::Mix(arg.to_string()),
        ("library", _) if arg == "albums" => Route::Albums,
        ("library", _) => Route::Tracks,
        ("search", _) if !arg.is_empty() => Route::Search,
        ("recents", _) => Route::Recents,
        ("home", _) => Route::Home,
        ("insights", _) => Route::Insights,
        _ => return None,
    })
}

/// "Go to In Rainbows" for the title's tooltip.
pub fn tooltip(app: &App, context: Option<&str>) -> String {
    let Some(ctx) = context else { return "Go to the album".into() };
    if context_route(app, ctx).is_none() {
        return if ctx.starts_with("radio:") || ctx.starts_with("similar:") { "Show the queue".into() } else { "Go to the album".into() };
    }
    format!("Go to {}", crate::panels::context_title(&app.store(), Some(ctx)))
}

impl App {
    /// Show what the playing track is playing from (the bar's title was clicked).
    pub fn show_playing_source(self: &Rc<Self>) {
        let Some(t) = self.player().now_index() else { return };
        let ctx = self.playing_context();
        let route = ctx.as_deref().and_then(|c| context_route(self, c));
        let Some(route) = route else {
            if let Some(c) = ctx.as_deref().filter(|c| c.starts_with("radio:") || c.starts_with("similar:")) {
                // The queue, with its "Now playing" row pulsing. Already open, nothing else
                // changes on screen, so a note says why.
                if self.player().show_queue() {
                    crate::panels::show_now_playing();
                    let name = crate::panels::context_title(&self.store(), Some(c));
                    self.toast(&format!("{name} has no page of its own — its tracks are in the queue"));
                } else {
                    glib::timeout_add_local_once(std::time::Duration::from_millis(250), crate::panels::show_now_playing);
                }
            } else {
                // Played from somewhere without a page of its own: its album.
                let album = { let s = self.store(); s.tracks[t].album.map(|a| s.albums[a].id) };
                if let Some(a) = album {
                    self.go(Route::Album(a));
                    self.reveal_track(t);
                }
            }
            return;
        };
        let ctx = ctx.unwrap_or_default();
        if let Some(q) = ctx.strip_prefix("search:") {
            crate::pages::set_search(q);
        }
        // The Tracks page shows liked tracks only when it plays from those.
        let liked = ctx == "library:liked";
        if route == Route::Tracks {
            crate::pages::collections::open_liked(liked);
        }
        if route == self.route() {
            if route == Route::Tracks && crate::pages::collections::liked_shown() != liked || route == Route::Search {
                self.refresh();
            }
        } else {
            self.go(route);
        }
        self.reveal_track(t);
    }
}
