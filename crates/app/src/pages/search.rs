//! Search: one field, results grouped as Top result, Tracks, Artists, Albums, Playlists, Genres.
//! Instant, and insensitive to case, accents and script.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::app::{App, Page};
use crate::cards::CardKind;
use crate::hero::{empty, section_title, section_title_more};
use crate::list::{Block, CardSection, PageList};
use crate::nav::Route;
use crate::search::{Top, search};
use crate::table::Section;
use crate::widgets::{cover, ellipsized, label};

thread_local! {
    /// The last query, so Back to Search shows the same results.
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Start the next Search page with this query.
pub fn set_search(q: &str) {
    LAST.with(|l| *l.borrow_mut() = q.to_string());
}

pub fn build(app: &Rc<App>) -> Page {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let head = gtk::WindowHandle::new();
    let hb = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    hb.add_css_class("sn-searchhead");
    let entry = gtk::SearchEntry::new();
    entry.add_css_class("sn-searchbar");
    entry.set_placeholder_text(Some("Search tracks, artists, albums, playlists, genres"));
    crate::a11y::name_field(&entry, "Search");
    entry.set_hexpand(true);
    entry.set_search_delay(80);
    hb.append(&entry);
    head.set_child(Some(&hb));
    root.append(&head);
    let pl = PageList::new(app);
    root.append(&pl.root);

    let show_all_tracks: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
    let update = {
        let (a, w, all) = (Rc::downgrade(app), Rc::downgrade(&pl), show_all_tracks.clone());
        Rc::new(move |q: &str| {
            let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
            LAST.with(|l| *l.borrow_mut() = q.to_string());
            pl.set_blocks(results(&app, &pl, q, *all.borrow(), &all));
        })
    };
    let up = update.clone();
    let all = show_all_tracks.clone();
    entry.connect_search_changed(move |e| {
        *all.borrow_mut() = false;
        up(&e.text());
    });
    let last = LAST.with(|l| l.borrow().clone());
    entry.set_text(&last);
    update(&last);
    Page { route: Route::Search, root: root.upcast(), list: Some(pl), filter: Some(entry.clone()), focus: Some(entry.upcast()) }
}

fn results(app: &Rc<App>, pl: &Rc<PageList>, q: &str, all_tracks: bool, flag: &Rc<RefCell<bool>>) -> Vec<Block> {
    let store = app.store();
    let mut blocks = Vec::new();
    if q.trim().is_empty() {
        let mut genres: Vec<usize> = (0..store.genres.len()).filter(|&g| !store.genres[g].tracks.is_empty()).collect();
        genres.sort_by_key(|&g| std::cmp::Reverse(store.genres[g].tracks.len()));
        blocks.push(Block::Widget(section_title("Browse genres")));
        blocks.push(Block::Cards(CardSection::new(CardKind::Genre, genres, 0)));
        return blocks;
    }
    let t0 = std::time::Instant::now();
    let hits = search(&store, q);
    tracing::debug!("search {q:?}: {} µs", t0.elapsed().as_micros());
    if hits.is_empty() {
        blocks.push(Block::Widget(empty("system-search-symbolic", "No results", &format!("Nothing in your library matches “{q}”."))));
        return blocks;
    }
    if let Some(top) = hits.top {
        blocks.push(Block::Widget(section_title("Top result")));
        blocks.push(Block::Widget(top_result(app, top)));
    }
    if !hits.tracks.is_empty() {
        const FEW: usize = 8;
        let shown: Vec<usize> = if all_tracks { hits.tracks.clone() } else { hits.tracks.iter().copied().take(FEW).collect() };
        let title = format!("Tracks · {}", hits.tracks.len());
        if hits.tracks.len() > FEW && !all_tracks {
            let (a, w, f, q) = (Rc::downgrade(app), Rc::downgrade(pl), flag.clone(), q.to_string());
            blocks.push(Block::Widget(section_title_more(&title, move || {
                let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
                *f.borrow_mut() = true;
                pl.set_blocks(results(&app, &pl, &q, true, &f));
            })));
        } else {
            blocks.push(Block::Widget(section_title(&title)));
        }
        let s = Section::from_tracks(app, format!("search:{q}"), &shown, true);
        s.attach(pl);
        blocks.push(Block::Widget(s.header.clone().upcast()));
        blocks.push(Block::Tracks(s));
    }
    for (title, kind, ids) in [
        ("Artists", CardKind::Artist, &hits.artists),
        ("Albums", CardKind::Album, &hits.albums),
        ("Playlists", CardKind::Playlist, &hits.playlists),
        ("Genres", CardKind::Genre, &hits.genres),
    ] {
        if !ids.is_empty() {
            blocks.push(Block::Widget(section_title(&format!("{title} · {}", ids.len()))));
            blocks.push(Block::Cards(CardSection::new(kind, ids.clone(), 24)));
        }
    }
    blocks
}

fn top_result(app: &Rc<App>, top: Top) -> gtk::Widget {
    let store = app.store();
    // (art, title, kind, subtitle, round art, page, what Play plays)
    type TopView = (Option<crate::art::Art>, String, &'static str, String, bool, Option<Route>, (String, Vec<usize>));
    let (art, title, kind, sub, round, route, play): TopView = match top {
        Top::Track(t) => {
            let tr = &store.tracks[t];
            (tr.art.clone(), tr.title.clone(), "Track", tr.artist.clone(), false, tr.album.map(|a| Route::Album(store.albums[a].id)), ("search".into(), vec![t]))
        }
        Top::Album(i) => {
            let (c, t) = CardKind::Album.tracks(app, i);
            let a = &store.albums[i];
            (a.art.clone(), a.title.clone(), "Album", a.artist.clone(), false, Some(Route::Album(a.id)), (c, t))
        }
        Top::Artist(i) => {
            let (c, t) = CardKind::Artist.tracks(app, i);
            let a = &store.artists[i];
            (app.artist_photo(a.id).or_else(|| a.art.clone()), a.name.clone(), "Artist", crate::widgets::plural(a.tracks.len(), "track", "tracks"), true, Some(Route::Artist(a.id)), (c, t))
        }
        Top::Genre(i) => {
            let (c, t) = CardKind::Genre.tracks(app, i);
            let g = &store.genres[i];
            (g.arts.first().cloned(), g.name.clone(), "Genre", crate::widgets::plural(g.tracks.len(), "track", "tracks"), false, Some(Route::Genre(g.id)), (c, t))
        }
        Top::Playlist(i) => {
            let (c, t) = CardKind::Playlist.tracks(app, i);
            let p = &store.playlists[i];
            (p.cover.clone().or(p.mosaic.first().cloned()), p.title.clone(), "Playlist", crate::widgets::plural(p.entries.len(), "track", "tracks"), false, Some(Route::Playlist(p.id)), (c, t))
        }
    };
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    b.add_css_class("sn-top-result");
    b.set_halign(gtk::Align::Start);
    let c = cover(art.as_ref(), 96, if round { "round" } else { "r6" });
    b.append(&c);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    text.set_valign(gtk::Align::Center);
    let t = ellipsized(&title, "sn-top-title");
    t.set_max_width_chars(40);
    text.append(&t);
    text.append(&label(&format!("{kind} · {sub}"), "sn-card-sub"));
    let playb = crate::widgets::text_button("media-playback-start-symbolic", "Play", "sn-primary");
    playb.set_halign(gtk::Align::Start);
    playb.set_margin_top(8);
    let action = super::play_fn(app, play.0, play.1);
    match top {
        // Every track found plays as "search", so its button goes by the track itself.
        Top::Track(t) => app.register_play_track(&playb, store.tracks[t].id, Some("Play"), move || (action.play)(false)),
        _ => app.register_play_button(&playb, &action, Some("Play")),
    }
    text.append(&playb);
    b.append(&text);
    if let Some(r) = route {
        let click = gtk::GestureClick::new();
        let a = Rc::downgrade(app);
        click.connect_released(move |_, _, _, _| {
            if let Some(app) = a.upgrade() {
                app.go(r.clone());
            }
        });
        c.add_controller(click);
        c.set_cursor_from_name(Some("pointer"));
        let click = gtk::GestureClick::new();
        let (a, r2) = (Rc::downgrade(app), route_clone(&top, &store));
        click.connect_released(move |_, _, _, _| {
            if let (Some(app), Some(r)) = (a.upgrade(), r2.clone()) {
                app.go(r);
            }
        });
        t.add_controller(click);
        t.set_cursor_from_name(Some("pointer"));
        // The title is the way in from the keyboard (the cover goes to the same place).
        t.set_accessible_role(gtk::AccessibleRole::Link);
        let (a, r3) = (Rc::downgrade(app), route_clone(&top, &store));
        crate::a11y::clickable(&t, &title, move || {
            if let (Some(app), Some(r)) = (a.upgrade(), r3.clone()) {
                app.go(r);
            }
        });
    }
    b.upcast()
}

fn route_clone(top: &Top, store: &crate::store::Store) -> Option<Route> {
    Some(match *top {
        Top::Track(t) => Route::Album(store.albums[store.tracks[t].album?].id),
        Top::Album(i) => Route::Album(store.albums[i].id),
        Top::Artist(i) => Route::Artist(store.artists[i].id),
        Top::Genre(i) => Route::Genre(store.genres[i].id),
        Top::Playlist(i) => Route::Playlist(store.playlists[i].id),
    })
}
