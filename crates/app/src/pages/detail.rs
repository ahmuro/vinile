//! Album, artist, genre, playlist and mix pages: hero, filter, track table, related cards.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::app::{App, Page};
use crate::cards::CardKind;
use crate::hero::{HeroSpec, filter_bar, hero, meta_line, section_title, section_title_more, sticky};
use crate::list::{Block, CardSection, PageList};
use crate::nav::Route;
use crate::table::{DragPayload, Row, Section};
use crate::widgets::{cover, fmt_total, mosaic, plural};

fn shadowed(w: gtk::Widget) -> gtk::Widget {
    w.add_css_class("sn-cover-shadow");
    w
}

fn more_fn(app: &Rc<App>, kind: CardKind, i: usize) -> crate::hero::MoreFn {
    let a = Rc::downgrade(app);
    Rc::new(move |anchor| {
        if let Some(app) = a.upgrade() {
            crate::menu::card_menu(&app, kind, i, anchor, None);
        }
    })
}

/// Filter bar wired to one section; beside the field, a way back to the rows' own order
/// (`order`, e.g. "Playlist order") once a column sorts them.
fn section_filter(sec: &Rc<Section>, placeholder: &str, order: &str) -> (gtk::Widget, gtk::SearchEntry) {
    let w = Rc::downgrade(sec);
    let (bar, entry) = filter_bar(placeholder, &[], move |q| {
        if let Some(s) = w.upgrade() {
            s.set_filter(q);
        }
    });
    let b = crate::table::order_button(order);
    b.set_widget_name("original-order");
    let w = Rc::downgrade(sec);
    b.connect_clicked(move |_| {
        if let Some(s) = w.upgrade() {
            s.original_order();
        }
    });
    sec.set_order_button(&b);
    if let Some(row) = bar.downcast_ref::<gtk::Box>() {
        row.insert_child_after(&b, Some(&entry));
    }
    (bar, entry)
}

pub fn album(app: &Rc<App>, id: i64) -> Page {
    let store = app.store();
    let ai = store.album_ix[&id];
    let al = &store.albums[ai];
    let pl = PageList::new(app);
    let context = format!("album:{id}");
    let play = super::play_fn(app, context.clone(), al.tracks.clone());
    let artist_link = al.artist_id.map(|a| format!("artist:{a}"));
    let kind = if al.compilation { "COMPILATION" } else { "ALBUM" };
    pl.widget(hero(
        app,
        HeroSpec {
            kind,
            title: &al.title,
            meta: meta_line(
                app,
                &[
                    (al.artist.clone(), artist_link),
                    (al.year.map(|y| y.to_string()).unwrap_or_default(), None),
                    (plural(al.tracks.len(), "track", "tracks"), None),
                    (fmt_total(store.duration_of(&al.tracks)), None),
                ],
                store.badge(&al.tracks).as_deref(),
            ),
            art: {
                let art = shadowed(cover(al.art.as_ref(), 200, "r6").upcast());
                // A click looks at it closely (the cover view, on this album).
                if al.art.is_some() { crate::coverview::album_opener(app, art, id) } else { art }
            },
            bg: al.art.as_ref(),
            on_play: Some(play.clone()),
            more: Some(more_fn(app, CardKind::Album, ai)),
            extra: Vec::new(),
            banner: None,
            radio: Some(crate::radio::Seed::Album(id)),
        },
    ));
    pl.set_sticky(&sticky(app, &al.title, al.art.as_ref(), Some(play)));
    let sec = Section::from_tracks(app, context, &al.tracks, false);
    sec.attach(&pl);
    let (bar, entry) = section_filter(&sec, "Filter in album", "Album order");
    pl.widget(bar);
    pl.widget(sec.header.clone());
    pl.push(Block::Tracks(sec));

    // More by the album artist.
    if let Some(&ar) = al.artist_id.and_then(|a| store.artist_ix.get(&a)) {
        let artist = &store.artists[ar];
        if al.tracks.len() == 1 {
            // A single track in the library: show the artist's other tracks.
            let others: Vec<usize> = artist.tracks.iter().copied().filter(|t| !al.tracks.contains(t)).collect();
            if !others.is_empty() {
                pl.widget(section_title(&format!("More by {}", artist.name)));
                let s = Section::from_tracks(app, format!("artist:{}", artist.id), &others, true);
                s.attach(&pl);
                pl.widget(s.header.clone());
                pl.push(Block::Tracks(s));
            }
        } else {
            let others: Vec<usize> = artist.albums.iter().copied().filter(|&a| a != ai).collect();
            if !others.is_empty() {
                let (a, aid) = (Rc::downgrade(app), artist.id);
                pl.widget(section_title_more(&format!("More by {}", artist.name), move || {
                    if let Some(app) = a.upgrade() {
                        app.go(Route::Artist(aid));
                    }
                }));
                pl.push(Block::Cards(CardSection::one_row(CardKind::Album, others)));
            }
        }
    }
    pl.relayout();
    Page::of_list(Route::Album(id), pl, Some(entry))
}

pub fn artist(app: &Rc<App>, id: i64) -> Page {
    let store = app.store();
    let xi = store.artist_ix[&id];
    let ar = &store.artists[xi];
    let pl = PageList::new(app);
    let context = format!("artist:{id}");
    let top = store.top_tracks(xi);
    let play = super::play_fn(app, context.clone(), top.clone());
    let n_albums = ar.albums.len();
    app.online.want_artist(id);
    let photo = app.artist_photo(id);
    let art = match &photo {
        Some(p) => shadowed(cover(Some(p), 200, "round").upcast()),
        None => shadowed(crate::hero::initials_tile(app, &ar.name, ar.art.as_ref(), 200)),
    };
    let banner = app.online.banners.borrow().get(&id).and_then(|f| gtk::gdk::Texture::from_filename(f).ok());
    pl.widget(hero(
        app,
        HeroSpec {
            kind: "ARTIST",
            title: &ar.name,
            meta: meta_line(
                app,
                &[
                    (plural(ar.tracks.len(), "track", "tracks"), None),
                    (if n_albums > 0 { plural(n_albums, "album", "albums") } else { String::new() }, None),
                    (fmt_total(store.duration_of(&ar.tracks)), None),
                ],
                None,
            ),
            art,
            bg: photo.as_ref().or(ar.art.as_ref()),
            on_play: Some(play.clone()),
            more: Some(more_fn(app, CardKind::Artist, xi)),
            extra: Vec::new(),
            banner,
            radio: Some(crate::radio::Seed::Artist(id)),
        },
    ));
    pl.set_sticky(&sticky(app, &ar.name, photo.as_ref().or(ar.art.as_ref()), Some(play)));

    // Top tracks: five, by your plays; "Show all" expands to every track.
    const TOP: usize = 5;
    let short: Vec<usize> = top.iter().copied().take(TOP).collect();
    let sec = Section::from_tracks(app, context.clone(), &short, true);
    sec.attach(&pl);
    let title_block = if top.len() > TOP {
        let (a, w, ctx, all) = (Rc::downgrade(app), Rc::downgrade(&pl), context.clone(), top.clone());
        section_title_more("Top tracks", move || {
            let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
            let s = Section::from_tracks(&app, ctx.clone(), &all, true);
            s.attach(&pl);
            // Blocks: hero, title, header, rows, … → swap header + rows.
            pl.replace_block(2, Block::Widget(s.header.clone().upcast()));
            pl.replace_block(3, Block::Tracks(s));
        })
    } else {
        section_title("Top tracks")
    };
    pl.widget(title_block);
    pl.widget(sec.header.clone());
    pl.push(Block::Tracks(sec));
    if !ar.albums.is_empty() {
        pl.widget(section_title("Albums"));
        pl.push(Block::Cards(CardSection::new(CardKind::Album, ar.albums.clone(), 0)));
    }
    if !ar.appears_on.is_empty() {
        pl.widget(section_title("Appears on"));
        pl.push(Block::Cards(CardSection::new(CardKind::Album, ar.appears_on.clone(), 0)));
    }
    let similar = similar_artists(app, &store, id, 12);
    if !similar.is_empty() {
        pl.widget(section_title("Similar artists in your library"));
        pl.push(Block::Cards(CardSection::one_row(CardKind::Artist, similar)));
    }
    pl.relayout();
    Page::of_list(Route::Artist(id), pl, None)
}

/// Artists whose analysed tracks sound closest to this one's (store indices, closest first).
fn similar_artists(app: &Rc<App>, store: &crate::store::Store, id: i64, n: usize) -> Vec<usize> {
    let sound = app.sound.borrow();
    let Some(sound) = sound.as_ref().filter(|s| !s.index.is_empty()) else { return Vec::new() };
    let groups: Vec<(i64, Vec<i64>)> = store
        .artists
        .iter()
        .filter(|a| !a.tracks.is_empty())
        .map(|a| (a.id, a.tracks.iter().map(|&t| store.tracks[t].id).filter(|t| sound.index.contains(*t)).collect::<Vec<_>>()))
        .filter(|(_, t)| !t.is_empty())
        .collect();
    sound.index.similar_groups(&groups, id, n).into_iter().filter_map(|(a, _)| store.artist_ix.get(&a).copied()).collect()
}

pub fn genre(app: &Rc<App>, id: i64) -> Page {
    let store = app.store();
    let gi = store.genre_ix[&id];
    let g = &store.genres[gi];
    let pl = PageList::new(app);
    let context = format!("genre:{id}");
    let play = super::play_fn(app, context.clone(), g.tracks.clone());
    // Top artists in this genre, by number of tracks.
    let mut counts: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for &t in &g.tracks {
        for (aid, _) in &store.tracks[t].credits {
            if let Some(&x) = store.artist_ix.get(aid) {
                *counts.entry(x).or_default() += 1;
            }
        }
    }
    let mut artists: Vec<(usize, usize)> = counts.into_iter().collect();
    artists.sort_by_key(|&(x, n)| (std::cmp::Reverse(n), x));
    let tile = gtk::Overlay::new();
    tile.set_child(Some(&mosaic(&g.arts, 200)));
    let tint = gtk::Box::new(gtk::Orientation::Vertical, 0);
    tint.add_css_class("sn-genre-tile");
    tint.add_css_class("hero");
    if let Some(a) = g.arts.first() {
        tint.add_css_class(&app.palettes.class_for(&a.palette));
    }
    let icon = gtk::Image::from_icon_name(crate::genres::icon_for(&g.name));
    icon.set_pixel_size(72);
    icon.set_vexpand(true);
    tint.append(&icon);
    tile.add_overlay(&tint);
    tile.set_overflow(gtk::Overflow::Hidden);
    tile.add_css_class("sn-cover");
    tile.add_css_class("r6");
    tile.set_valign(gtk::Align::Center);
    pl.widget(hero(
        app,
        HeroSpec {
            kind: "GENRE",
            title: &g.name,
            meta: meta_line(
                app,
                &[
                    (plural(g.tracks.len(), "track", "tracks"), None),
                    (plural(artists.len(), "artist", "artists"), None),
                    (fmt_total(store.duration_of(&g.tracks)), None),
                ],
                None,
            ),
            art: shadowed(tile.upcast()),
            bg: g.arts.first(),
            on_play: Some(play.clone()),
            more: Some(more_fn(app, CardKind::Genre, gi)),
            extra: Vec::new(),
            banner: None,
            radio: Some(crate::radio::Seed::Genre(g.id)),
        },
    ));
    pl.set_sticky(&sticky(app, &g.name, g.arts.first(), Some(play)));
    if !artists.is_empty() {
        pl.widget(section_title("Top artists"));
        pl.push(Block::Cards(CardSection::one_row(CardKind::Artist, artists.iter().map(|a| a.0).collect())));
    }
    pl.widget(section_title("Tracks"));
    let sec = Section::from_tracks(app, context, &g.tracks, true);
    sec.attach(&pl);
    let (bar, entry) = section_filter(&sec, "Filter in genre", "Default order");
    pl.widget(bar);
    pl.widget(sec.header.clone());
    pl.push(Block::Tracks(sec));
    pl.relayout();
    Page::of_list(Route::Genre(id), pl, Some(entry))
}

/// A mix's cover at `size`: its covers with its colour, kind and name over them.
pub fn mix_art(app: &Rc<App>, m: &crate::mixes::Mix, size: i32) -> gtk::Widget {
    let o = gtk::Overlay::new();
    let base: gtk::Widget = if m.art.len() == 4 { mosaic(&m.art, size) } else { cover(m.art.first(), size, "r6").upcast() };
    o.set_child(Some(&base));
    let (b, label, name) = crate::cards::mix_cover_parts();
    crate::cards::show_mix(app, &b, &label, &name, m, size);
    o.add_overlay(&b);
    o.set_overflow(gtk::Overflow::Hidden);
    o.add_css_class("sn-mix-art-frame");
    o.set_halign(gtk::Align::Start);
    o.set_valign(gtk::Align::Start);
    o.upcast()
}

pub fn mix(app: &Rc<App>, id: &str) -> Page {
    let set = app.mixes();
    let Some(mi) = set.get(id) else { return super::explore::build(app) };
    let m = &set.mixes[mi];
    let store = app.store();
    let pl = PageList::new(app);
    let context = m.context();
    let play = super::play_fn(app, context.clone(), m.tracks.clone());
    let bg = m.art.first();
    let mid = m.id.clone();
    let a = Rc::downgrade(app);
    let save: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(app) = a.upgrade() {
            crate::dialogs::save_mix(&app, &mid);
        }
    });
    pl.widget(hero(
        app,
        HeroSpec {
            kind: m.kind.label(),
            title: &m.title,
            meta: meta_line(
                app,
                &[(m.renewal().to_string(), None), (plural(m.tracks.len(), "track", "tracks"), None), (fmt_total(store.duration_of(&m.tracks)), None)],
                None,
            ),
            art: shadowed(mix_art(app, m, 200)),
            bg,
            on_play: Some(play.clone()),
            more: Some(more_fn(app, CardKind::Mix, mi)),
            extra: vec![("vinile-playlist-symbolic", "Save as playlist", save)],
            banner: None,
            radio: Some(crate::mixes::radio_seed(&store, m)),
        },
    ));
    pl.set_sticky(&sticky(app, &m.title, bg, Some(play)));
    let about = gtk::Label::new(Some(&m.about));
    about.add_css_class("sn-about");
    about.set_xalign(0.0);
    about.set_wrap(true);
    pl.widget(about.upcast::<gtk::Widget>());
    let sec = Section::from_tracks(app, &context, &m.tracks, true);
    sec.attach(&pl);
    let (bar, entry) = section_filter(&sec, "Filter in mix", "Mix order");
    pl.widget(bar);
    pl.widget(sec.header.clone());
    pl.push(Block::Tracks(sec));
    pl.relayout();
    Page::of_list(Route::Mix(id.to_string()), pl, Some(entry))
}

pub fn playlist(app: &Rc<App>, id: i64) -> Page {
    let store = app.store();
    let pi = store.playlist_ix[&id];
    let p = &store.playlists[pi];
    let pl = PageList::new(app);
    let context = format!("playlist:{id}");
    let tracks = p.tracks();
    let play = super::play_fn(app, context.clone(), tracks.clone());
    let missing = p.entries.iter().filter(|e| e.track.is_none()).count();
    let art: gtk::Widget = match &p.cover {
        Some(c) => cover(Some(c), 200, "r6").upcast(),
        None => mosaic(&p.mosaic, 200),
    };
    let bg = p.cover.as_ref().or(p.mosaic.first());
    let a = Rc::downgrade(app);
    let rename: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(app) = a.upgrade() {
            crate::dialogs::rename_playlist(&app, id);
        }
    });
    pl.widget(hero(
        app,
        HeroSpec {
            kind: "PLAYLIST",
            title: &p.title,
            meta: meta_line(
                app,
                &[
                    (p.file.clone(), None),
                    (plural(p.entries.len(), "track", "tracks"), None),
                    (if missing > 0 { format!("{missing} missing") } else { String::new() }, None),
                    (fmt_total(store.duration_of(&tracks)), None),
                ],
                None,
            ),
            art: shadowed(art),
            bg,
            on_play: Some(play.clone()),
            more: Some(more_fn(app, CardKind::Playlist, pi)),
            extra: vec![("document-edit-symbolic", "Rename", rename)],
            banner: None,
            radio: Some(crate::radio::Seed::Playlist(id)),
        },
    ));
    pl.set_sticky(&sticky(app, &p.title, bg, Some(play)));
    let rows: Vec<Row> = p
        .entries
        .iter()
        .enumerate()
        .map(|(e, en)| Row { track: en.track, entry: Some(e), location: en.location.clone() })
        .collect();
    let sec = Section::new(app, context, rows, true, Some(id));
    sec.attach(&pl);
    let (bar, entry) = section_filter(&sec, "Filter in playlist", "Playlist order");
    pl.widget(bar);
    if p.entries.is_empty() {
        pl.widget(crate::hero::empty(
            "vinile-playlist-symbolic",
            "This playlist is empty",
            "Drag tracks here or onto the playlist in the sidebar, or use “Add to playlist” in any track's menu.",
        ));
    } else {
        pl.widget(sec.header.clone());
        pl.push(Block::Tracks(sec));
    }
    // Dropping anywhere else on the page appends to the playlist.
    let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY);
    let a = Rc::downgrade(app);
    drop.connect_drop(move |_, v, _, _| {
        let (Some(app), Some(p)) = (a.upgrade(), v.get::<String>().ok().and_then(|t| DragPayload::parse(&t))) else { return false };
        if p.playlist == Some(id) {
            return false;
        }
        app.add_ids_to_playlist(id, &p.tracks, None);
        true
    });
    pl.root.add_controller(drop);
    pl.relayout();
    Page::of_list(Route::Playlist(id), pl, Some(entry))
}
