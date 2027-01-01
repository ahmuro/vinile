//! Home: your year (in December and January), what to continue, mixes made for you, what you
//! played recently, moods, your playlists, most played, liked, genre and decade mixes, and
//! recently added. Explore has every mix.

use std::collections::HashSet;
use std::rc::Rc;

use vinile_library::{Library, listening};

use crate::app::{App, Page};
use crate::cards::CardKind;
use crate::hero::{compact_hero, section_title, section_title_more, sticky};
use crate::list::{Block, CardSection, PageList};
use crate::mixes::MixKind;
use crate::nav::Route;
use crate::table::Section;
use crate::widgets::plural;

fn greeting() -> &'static str {
    let h = gtk::glib::DateTime::now_local().map(|d| d.hour()).unwrap_or(12);
    match h {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    }
}

/// "Your 2026" in December and January, once the year has some plays: leads to its numbers and
/// cards in Insights.
fn year_in_music(app: &Rc<App>) -> Option<gtk::Widget> {
    let now = super::listening::now_ms();
    let year = listening::recap_year(now)?;
    let range = listening::Range::Year(year);
    let some = app.lib.reader().and_then(|c| listening::has_plays(&c, now, range, 20)).unwrap_or(false);
    let a = Rc::downgrade(app);
    some.then(|| {
        super::explore::hint(&format!("Your {year}: the artists and songs you played most, with cards to share."), Some((&format!("See your {year}"), Box::new(move || {
            if let Some(app) = a.upgrade() {
                super::listening::open(&app, range);
            }
        }))))
    })
}

pub fn build(app: &Rc<App>) -> Page {
    let store = app.store();
    let pl = PageList::new(app);
    let all: Vec<usize> = (0..store.tracks.len()).collect();
    let meta = format!(
        "{} · {} · {}",
        plural(store.tracks.len(), "track", "tracks"),
        plural(store.albums.iter().filter(|a| !a.tracks.is_empty()).count(), "album", "albums"),
        plural(store.playlists.len(), "playlist", "playlists")
    );
    let art = store.tracks.iter().find_map(|t| t.art.as_ref());
    let play = super::play_fn(app, "library:tracks".into(), all);
    pl.widget(compact_hero(app, greeting(), &meta, art, Some(play.clone())));
    pl.set_sticky(&sticky(app, "Home", art, Some(play)));

    if store.tracks.is_empty() {
        let body = if app.scanning.get() {
            "Vinile is reading your music folder. Tracks appear here as soon as the scan finishes."
        } else {
            "No music found. Settings → Library shows which folder Vinile reads."
        };
        pl.widget(crate::hero::empty("vinile-album-symbolic", "Your library is empty", body));
        pl.relayout();
        return Page::of_list(Route::Home, pl, None);
    }

    let mixes = app.mixes();
    let to_explore = |app: &Rc<App>| {
        let a = Rc::downgrade(app);
        move || {
            if let Some(app) = a.upgrade() {
                app.go(Route::Explore);
            }
        }
    };
    let mix_row = |title: &str, ids: Vec<usize>| {
        if !ids.is_empty() {
            pl.widget(section_title_more(title, to_explore(app)));
            pl.push(Block::Cards(CardSection::one_row(CardKind::Mix, ids)));
        }
    };

    if let Some(w) = year_in_music(app) {
        pl.widget(w);
    }
    let n = app.refresh_continue();
    if n > 0 {
        pl.widget(section_title("Continue playing"));
        pl.push(Block::Cards(CardSection::one_row(CardKind::Continue, (0..n).collect())));
    }
    mix_row("Made for you", mixes.of(|k| matches!(k, MixKind::Discovery | MixKind::Daily(_) | MixKind::Forgotten)));

    let history = app.lib.reader().ok().and_then(|c| Library::history(&c, 600).ok()).unwrap_or_default();

    // Recently played: the contexts you played from, newest first.
    let mut seen = HashSet::new();
    let mut recent: Vec<(CardKind, usize)> = Vec::new();
    for e in &history {
        let t = store.track_ix.get(&e.track_id).copied();
        if let Some(c) = super::context_card(app, &store, e.context.as_deref(), t)
            && seen.insert(c) {
                recent.push(c);
            }
        if recent.len() >= 24 {
            break;
        }
    }
    if !recent.is_empty() {
        let a = Rc::downgrade(app);
        pl.widget(section_title_more("Recently played", move || {
            if let Some(app) = a.upgrade() {
                app.go(Route::Recents);
            }
        }));
        pl.push(Block::Cards(Rc::new(CardSection {
            items: recent,
            limit: usize::MAX,
            max_per_row: 0,
            per_row: std::cell::Cell::new(6),
        })));
    }

    if !app.settings.borrow().analysis && !mixes.mixes.is_empty() {
        pl.widget(super::explore::analysis_hint(app, "Turn on audio analysis for daily mixes of what you listen to and mood mixes."));
    } else {
        mix_row("Moods", mixes.of(|k| matches!(k, MixKind::Mood(_))));
    }

    if !store.playlists.is_empty() {
        pl.widget(section_title("Your playlists"));
        pl.push(Block::Cards(CardSection::one_row(CardKind::Playlist, (0..store.playlists.len()).collect())));
    }

    // Most played (all time), by counted plays.
    let mut most: Vec<usize> = (0..store.tracks.len()).filter(|&t| store.plays(t) > 0).collect();
    most.sort_by_key(|&t| (std::cmp::Reverse(store.plays(t)), std::cmp::Reverse(store.last_played(t))));
    most.truncate(10);
    if !most.is_empty() {
        pl.widget(section_title("Most played"));
        let s = Section::from_tracks(app, "home:most-played", &most, true);
        s.attach(&pl);
        pl.widget(s.header.clone());
        pl.push(Block::Tracks(s));
    }

    let liked: Vec<usize> = (0..store.tracks.len()).filter(|&t| store.liked(t)).collect();
    if !liked.is_empty() {
        let a = Rc::downgrade(app);
        pl.widget(section_title_more("Liked tracks", move || {
            if let Some(app) = a.upgrade() {
                app.go(Route::Tracks);
            }
        }));
        let s = Section::from_tracks(app, "library:liked", &liked.iter().copied().take(8).collect::<Vec<_>>(), true);
        s.attach(&pl);
        pl.widget(s.header.clone());
        pl.push(Block::Tracks(s));
    }

    mix_row("Genre mixes", mixes.genres_by_taste.clone());
    mix_row("Decades", mixes.of(|k| matches!(k, MixKind::Decade(_))));

    let mut added: Vec<usize> = (0..store.albums.len()).filter(|&a| !store.albums[a].tracks.is_empty()).collect();
    added.sort_by_key(|&a| (std::cmp::Reverse(store.albums[a].added_at), a));
    let a = Rc::downgrade(app);
    pl.widget(section_title_more("Recently added", move || {
        if let Some(app) = a.upgrade() {
            app.show_recently_added();
        }
    }));
    pl.push(Block::Cards(CardSection::one_row(CardKind::Album, added)));
    pl.relayout();
    Page::of_list(Route::Home, pl, None)
}
