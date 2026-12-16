//! Tracks, Albums, Artists and Genres: compact header, filter, then the virtualized list.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::app::{App, Page};
use crate::cards::CardKind;
use crate::hero::{compact_hero, filter_bar, sticky};
use crate::list::{Block, CardSection, PageList};
use crate::nav::Route;
use crate::search::{fold, matches_all};
use crate::store::sort_key;
use crate::table::Section;
use crate::widgets::{fmt_count, fmt_total, plural};

thread_local! {
    /// The next Tracks page opens with "Liked" on.
    static OPEN_LIKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The Tracks page shows liked tracks only.
    static LIKED_SHOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The next Albums page opens sorted by "Recently added" (its usual sort stays Artist).
    static OPEN_BY_ADDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Open the next Albums page sorted by "Recently added", once.
pub fn open_albums_by_added() {
    OPEN_BY_ADDED.with(|c| c.set(true));
}

/// Open the next Tracks page with only liked tracks (or all of them).
pub fn open_liked(on: bool) {
    OPEN_LIKED.with(|c| c.set(on));
}

pub fn liked_shown() -> bool {
    LIKED_SHOWN.with(|c| c.get())
}

pub fn tracks(app: &Rc<App>) -> Page {
    LIKED_SHOWN.with(|c| c.set(false));
    let store = app.store();
    let pl = PageList::new(app);
    let all: Vec<usize> = (0..store.tracks.len()).collect();
    let liked: Vec<usize> = all.iter().copied().filter(|&t| store.liked(t)).collect();
    let meta = format!("{} · {}", plural(all.len(), "track", "tracks"), fmt_total(store.duration_of(&all)));
    let section = Section::from_tracks(app, "library:tracks", &all, true);
    section.attach(&pl);
    let current: Rc<RefCell<Rc<Section>>> = Rc::new(RefCell::new(section.clone()));

    let play = {
        let (a, cur, cur2) = (Rc::downgrade(app), current.clone(), current.clone());
        crate::hero::PlayAction {
            context: Rc::new(move || cur2.borrow().context.clone()),
            play: Rc::new(move |shuffle| {
                if let Some(app) = a.upgrade() {
                    let s = cur.borrow().clone();
                    app.play(&s.context, &s.tracks(), 0, shuffle);
                }
            }),
        }
    };
    let art = store.tracks.first().and_then(|t| t.art.as_ref());
    pl.widget(compact_hero(app, "Tracks", &meta, art, Some(play.clone())));
    pl.set_sticky(&sticky(app, "Tracks", art, Some(play)));

    let liked_btn = gtk::ToggleButton::new();
    liked_btn.add_css_class("sn-chip-btn");
    let r = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    r.append(&gtk::Image::from_icon_name("vinile-heart-symbolic"));
    r.append(&gtk::Label::new(Some(&format!("Liked · {}", fmt_count(liked.len())))));
    liked_btn.set_child(Some(&r));
    liked_btn.set_tooltip_text(Some("Show only the tracks you liked"));
    let cur = current.clone();
    let (bar, entry) = filter_bar("Filter tracks", &[liked_btn.clone().upcast()], move |q| cur.borrow().set_filter(q));
    let order = crate::table::order_button("Default order");
    order.set_widget_name("original-order");
    let cur = current.clone();
    order.connect_clicked(move |_| cur.borrow().original_order());
    section.set_order_button(&order);
    if let Some(row) = bar.downcast_ref::<gtk::Box>() {
        row.insert_child_after(&order, Some(&entry));
    }
    pl.widget(bar);
    let fixed = 2;
    pl.push(Block::Widget(section.header.clone().upcast()));
    pl.push(Block::Tracks(section));
    let (a, w, cur, e) = (Rc::downgrade(app), Rc::downgrade(&pl), current.clone(), entry.clone());
    liked_btn.connect_toggled(move |b| {
        let order = &order;
        let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
        LIKED_SHOWN.with(|c| c.set(b.is_active()));
        let ids = if b.is_active() { liked.clone() } else { (0..app.store().tracks.len()).collect() };
        let s = Section::from_tracks(&app, if b.is_active() { "library:liked" } else { "library:tracks" }, &ids, true);
        s.attach(&pl);
        s.set_filter(&e.text());
        s.set_order_button(order);
        *cur.borrow_mut() = s.clone();
        pl.replace_tail(fixed, vec![Block::Widget(s.header.clone().upcast()), Block::Tracks(s)]);
    });
    if OPEN_LIKED.with(|c| c.replace(false)) {
        liked_btn.set_active(true);
    }
    pl.relayout();
    Page::of_list(Route::Tracks, pl, Some(entry))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AlbumSort {
    Artist,
    Title,
    Year,
    Added,
}

pub fn albums(app: &Rc<App>) -> Page {
    let store = app.store();
    let pl = PageList::new(app);
    let n = store.albums.iter().filter(|a| !a.tracks.is_empty()).count();
    let all_tracks: Vec<usize> = (0..store.tracks.len()).collect();
    let art = store.albums.iter().find_map(|a| a.art.as_ref());
    let play = super::play_fn(app, "library:albums".into(), all_tracks);
    pl.widget(compact_hero(app, "Albums", &plural(n, "album", "albums"), art, Some(play.clone())));
    pl.set_sticky(&sticky(app, "Albums", art, Some(play)));
    let sort = gtk::DropDown::from_strings(&["Artist", "Title", "Year", "Recently added"]);
    sort.add_css_class("sn-dropdown");
    sort.set_tooltip_text(Some("Sort albums"));
    let state: Rc<RefCell<(String, AlbumSort)>> = Rc::new(RefCell::new((String::new(), AlbumSort::Artist)));
    let update = {
        let (a, w, state) = (Rc::downgrade(app), Rc::downgrade(&pl), state.clone());
        Rc::new(move || {
            let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
            let s = app.store();
            let (q, by) = state.borrow().clone();
            let q = fold(&q);
            let mut ids: Vec<usize> = (0..s.albums.len())
                .filter(|&i| !s.albums[i].tracks.is_empty() && (q.is_empty() || matches_all(&s.search.albums[i], &q)))
                .collect();
            match by {
                AlbumSort::Artist => ids.sort_by_cached_key(|&i| {
                    (sort_key(&s.albums[i].artist), s.albums[i].year.unwrap_or(0), sort_key(&s.albums[i].title))
                }),
                AlbumSort::Title => ids.sort_by_cached_key(|&i| sort_key(&s.albums[i].title)),
                AlbumSort::Year => ids.sort_by_key(|&i| (std::cmp::Reverse(s.albums[i].year.unwrap_or(0)), i)),
                AlbumSort::Added => ids.sort_by_key(|&i| (std::cmp::Reverse(s.albums[i].added_at), i)),
            }
            pl.replace_tail(2, vec![Block::Cards(CardSection::new(CardKind::Album, ids, 0))]);
        })
    };
    let (st, up) = (state.clone(), update.clone());
    let (bar, entry) = filter_bar("Filter albums", &[sort.clone().upcast()], move |q| {
        st.borrow_mut().0 = q.to_string();
        up();
    });
    let (st, up) = (state.clone(), update.clone());
    sort.connect_selected_notify(move |d| {
        st.borrow_mut().1 = match d.selected() {
            1 => AlbumSort::Title,
            2 => AlbumSort::Year,
            3 => AlbumSort::Added,
            _ => AlbumSort::Artist,
        };
        up();
    });
    pl.widget(bar);
    // After the bar is in (a sort change replaces what follows it).
    if OPEN_BY_ADDED.with(|c| c.replace(false)) {
        sort.set_selected(3);
    }
    update();
    Page::of_list(Route::Albums, pl, Some(entry))
}

pub fn artists(app: &Rc<App>) -> Page {
    let store = app.store();
    let pl = PageList::new(app);
    let mut order: Vec<usize> = (0..store.artists.len()).filter(|&i| !store.artists[i].tracks.is_empty()).collect();
    order.sort_by_cached_key(|&i| sort_key(&store.artists[i].name));
    let art = store.artists.iter().find_map(|a| a.art.as_ref());
    pl.widget(compact_hero(app, "Artists", &plural(order.len(), "artist", "artists"), art, None));
    pl.set_sticky(&sticky(app, "Artists", art, None));
    let with_albums = gtk::ToggleButton::with_label("With albums");
    with_albums.add_css_class("sn-chip-btn");
    with_albums.set_tooltip_text(Some("Only artists who have an album in your library"));
    let state: Rc<RefCell<(String, bool)>> = Rc::new(RefCell::new((String::new(), false)));
    let update = {
        let (a, w, state, order) = (Rc::downgrade(app), Rc::downgrade(&pl), state.clone(), order.clone());
        Rc::new(move || {
            let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
            let s = app.store();
            let (q, albums_only) = state.borrow().clone();
            let q = fold(&q);
            let ids: Vec<usize> = order
                .iter()
                .copied()
                .filter(|&i| (q.is_empty() || matches_all(&s.search.artists[i], &q)) && (!albums_only || !s.artists[i].albums.is_empty()))
                .collect();
            pl.replace_tail(2, vec![Block::Cards(CardSection::new(CardKind::Artist, ids, 0))]);
        })
    };
    let (st, up) = (state.clone(), update.clone());
    let (bar, entry) = filter_bar("Filter artists", &[with_albums.clone().upcast()], move |q| {
        st.borrow_mut().0 = q.to_string();
        up();
    });
    let (st, up) = (state.clone(), update.clone());
    with_albums.connect_toggled(move |b| {
        st.borrow_mut().1 = b.is_active();
        up();
    });
    pl.widget(bar);
    update();
    Page::of_list(Route::Artists, pl, Some(entry))
}

pub fn genres(app: &Rc<App>) -> Page {
    let store = app.store();
    let pl = PageList::new(app);
    let mut order: Vec<usize> = (0..store.genres.len()).filter(|&i| !store.genres[i].tracks.is_empty()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(store.genres[i].tracks.len()));
    let art = store.genres.iter().find_map(|g| g.arts.first());
    pl.widget(compact_hero(app, "Genres", &plural(order.len(), "genre", "genres"), art, None));
    pl.set_sticky(&sticky(app, "Genres", art, None));
    let w = Rc::downgrade(&pl);
    let a = Rc::downgrade(app);
    let all = order.clone();
    let (bar, entry) = filter_bar("Filter genres", &[], move |q| {
        let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
        let s = app.store();
        let q = fold(q);
        let ids: Vec<usize> = all.iter().copied().filter(|&i| q.is_empty() || matches_all(&s.search.genres[i], &q)).collect();
        pl.replace_tail(2, vec![Block::Cards(CardSection::new(CardKind::Genre, ids, 0))]);
    });
    pl.widget(bar);
    pl.push(Block::Cards(CardSection::new(CardKind::Genre, order, 0)));
    pl.relayout();
    Page::of_list(Route::Genres, pl, Some(entry))
}
