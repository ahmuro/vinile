//! The track table: a [`Section`] (rows, sorting, filtering, what to play) and the recycled
//! [`TrackRow`] widget. The same component is used on every page.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, glib};
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::list::{PageList, Recyclable};
use crate::nav::Route;
use crate::search::{fold, matches_all};
use crate::settings::Columns;
use crate::widgets::{ellipsized, fmt_duration, fmt_when, icon_button, label, set_cover, toggle_class};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Title,
    Artist,
    Album,
    Duration,
    Plays,
    LastPlayed,
    Added,
    Quality,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub track: Option<usize>,
    /// Index of the entry in its playlist.
    pub entry: Option<usize>,
    /// The playlist line (kept for missing entries and for edits).
    pub location: String,
}

impl Row {
    pub fn track(t: usize) -> Row {
        Row { track: Some(t), entry: None, location: String::new() }
    }
}

pub struct Section {
    app: Weak<App>,
    pub context: String,
    pub all: Vec<Row>,
    shown: RefCell<Vec<usize>>,
    pub show_album: bool,
    /// Rows are entries of this playlist (reorder, remove, drop to insert).
    pub playlist: Option<i64>,
    sort: Cell<Option<(SortKey, bool)>>,
    filter: RefCell<String>,
    pub header: gtk::Box,
    header_labels: RefCell<Vec<(SortKey, gtk::Label, String)>>,
    page: RefCell<Weak<PageList>>,
    /// Bumped on every sort/filter: rows with the same index now show other tracks.
    pub generation: Cell<u32>,
    /// Shown while sorted: puts the rows back in their own order.
    order_button: RefCell<Option<gtk::Button>>,
}

/// The button that undoes a sort ("Playlist order", "Album order"…), hidden until a column
/// header sorts the rows. The page wires its click to [`Section::original_order`].
pub fn order_button(text: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.add_css_class("sn-chip-btn");
    b.add_css_class("sn-order-btn");
    let r = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    r.append(&gtk::Image::from_icon_name("view-list-ordered-symbolic"));
    r.append(&gtk::Label::new(Some(text)));
    b.set_child(Some(&r));
    b.set_tooltip_text(Some("Undo the sorting"));
    b.set_focus_on_click(false);
    b.set_visible(false);
    b
}

impl Section {
    pub fn new(app: &Rc<App>, context: impl Into<String>, all: Vec<Row>, show_album: bool, playlist: Option<i64>) -> Rc<Section> {
        let n = all.len();
        let s = Rc::new(Section {
            app: Rc::downgrade(app),
            context: context.into(),
            all,
            shown: RefCell::new((0..n).collect()),
            show_album,
            playlist,
            sort: Cell::new(None),
            filter: RefCell::new(String::new()),
            header: gtk::Box::new(gtk::Orientation::Horizontal, 12),
            header_labels: RefCell::new(Vec::new()),
            page: RefCell::new(Weak::new()),
            generation: Cell::new(0),
            order_button: RefCell::new(None),
        });
        s.build_header(app);
        s
    }

    pub fn from_tracks(app: &Rc<App>, context: impl Into<String>, tracks: &[usize], show_album: bool) -> Rc<Section> {
        Section::new(app, context, tracks.iter().map(|&t| Row::track(t)).collect(), show_album, None)
    }

    pub fn attach(&self, pl: &Rc<PageList>) {
        *self.page.borrow_mut() = Rc::downgrade(pl);
    }

    pub fn len(&self) -> usize {
        self.shown.borrow().len()
    }

    pub fn row(&self, i: usize) -> Row {
        let k = self.shown.borrow().get(i).copied();
        k.map(|k| self.all[k].clone()).unwrap_or(Row { track: None, entry: None, location: String::new() })
    }

    /// Playable tracks of the visible rows, in order.
    pub fn tracks(&self) -> Vec<usize> {
        self.shown.borrow().iter().filter_map(|&k| self.all[k].track).collect()
    }

    pub fn play_from(&self, i: usize) {
        let Some(app) = self.app.upgrade() else { return };
        let shown = self.shown.borrow().clone();
        if self.all.get(shown.get(i).copied().unwrap_or(usize::MAX)).is_none_or(|r| r.track.is_none()) {
            return;
        }
        let start = shown[..i].iter().filter(|&&k| self.all[k].track.is_some()).count();
        app.play(&self.context, &self.tracks(), start, false);
    }

    pub fn set_filter(&self, q: &str) {
        *self.filter.borrow_mut() = fold(q);
        self.recompute();
    }

    pub fn filter_active(&self) -> bool {
        !self.filter.borrow().is_empty()
    }

    fn sort_by(&self, key: SortKey) {
        // Click: ascending → descending → original order.
        self.sort.set(match self.sort.get() {
            Some((k, false)) if k == key => Some((k, true)),
            Some((k, true)) if k == key => None,
            _ => Some((key, false)),
        });
        self.recompute();
    }

    fn recompute(&self) {
        let Some(app) = self.app.upgrade() else { return };
        let store = app.store();
        let f = self.filter.borrow().clone();
        let mut shown: Vec<usize> = (0..self.all.len())
            .filter(|&k| {
                f.is_empty()
                    || match self.all[k].track {
                        Some(t) => matches_all(&store.search.tracks[t], &f),
                        None => matches_all(&fold(&self.all[k].location), &f),
                    }
            })
            .collect();
        if let Some((key, desc)) = self.sort.get() {
            use crate::store::sort_key as sk;
            let tr = |k: usize| self.all[k].track.map(|t| &store.tracks[t]);
            shown.sort_by(|&a, &b| {
                let (ta, tb) = (tr(a), tr(b));
                let o = match (ta, tb) {
                    (Some(x), Some(y)) => match key {
                        SortKey::Title => sk(&x.title).cmp(&sk(&y.title)),
                        SortKey::Artist => sk(&x.artist).cmp(&sk(&y.artist)),
                        SortKey::Album => sk(&x.album_title).cmp(&sk(&y.album_title)),
                        SortKey::Duration => x.duration.total_cmp(&y.duration),
                        SortKey::Plays => store.plays(self.all[a].track.unwrap()).cmp(&store.plays(self.all[b].track.unwrap())),
                        SortKey::LastPlayed => store
                            .last_played(self.all[a].track.unwrap())
                            .cmp(&store.last_played(self.all[b].track.unwrap())),
                        SortKey::Added => x.added_at.cmp(&y.added_at),
                        SortKey::Quality => (x.lossless, x.bit_depth, x.sample_rate, x.bitrate)
                            .cmp(&(y.lossless, y.bit_depth, y.sample_rate, y.bitrate)),
                    },
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                };
                let o = if desc { o.reverse() } else { o };
                o.then(a.cmp(&b))
            });
        }
        *self.shown.borrow_mut() = shown;
        self.generation.set(self.generation.get() + 1);
        self.update_header_marks();
        if let Some(pl) = self.page.borrow().upgrade() {
            pl.relayout_in_place();
        }
    }

    pub fn is_sorted(&self) -> bool {
        self.sort.get().is_some()
    }

    /// Back to the rows' own order (the playlist's, the album's…).
    pub fn original_order(&self) {
        if self.sort.replace(None).is_some() {
            self.recompute();
        }
    }

    /// Show `b` while sorted (see [`order_button`]).
    pub fn set_order_button(&self, b: &gtk::Button) {
        b.set_visible(self.is_sorted());
        *self.order_button.borrow_mut() = Some(b.clone());
    }

    fn update_header_marks(&self) {
        if let Some(b) = self.order_button.borrow().as_ref() {
            b.set_visible(self.is_sorted());
        }
        for (k, l, text) in self.header_labels.borrow().iter() {
            let mark = match self.sort.get() {
                Some((s, false)) if s == *k => " ↑",
                Some((s, true)) if s == *k => " ↓",
                _ => "",
            };
            l.set_text(&format!("{text}{mark}"));
        }
    }

    fn build_header(self: &Rc<Self>, app: &Rc<App>) {
        let h = &self.header;
        h.add_css_class("sn-thead");
        let cols = app.settings.borrow().columns;
        let num = label("#", "");
        num.set_xalign(1.0);
        num.set_size_request(NUM_PX, -1);
        h.append(&num);
        let sp = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        sp.set_size_request(36, -1);
        h.append(&sp);
        let text_cols = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        text_cols.set_homogeneous(true);
        text_cols.set_hexpand(true);
        h.append(&text_cols);
        let mut labels = Vec::new();
        let mut add = |parent: &gtk::Box, key: SortKey, text: &str, chars: i32, right: bool| {
            let b = gtk::Button::new();
            b.add_css_class("sn-th");
            b.set_focus_on_click(false);
            let l = label(text, "");
            if right {
                l.set_xalign(1.0);
            }
            if chars > 0 {
                // Same pixel width as the row's column (the fonts differ, so not in characters).
                b.set_size_request(col_px(chars), -1);
            } else {
                l.set_width_chars(1);
                l.set_ellipsize(gtk::pango::EllipsizeMode::End);
            }
            b.set_child(Some(&l));
            b.set_tooltip_text(Some("Sort (again: reverse)"));
            let w = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(s) = w.upgrade() {
                    s.sort_by(key);
                }
            });
            parent.append(&b);
            labels.push((key, l, text.to_string()));
        };
        add(&text_cols, SortKey::Title, "TITLE", 0, false);
        add(&text_cols, SortKey::Artist, "ARTIST", 0, false);
        if self.show_album {
            add(&text_cols, SortKey::Album, "ALBUM", 0, false);
        }
        if cols.plays {
            add(h, SortKey::Plays, "PLAYS", 5, true);
        }
        if cols.last_played {
            add(h, SortKey::LastPlayed, "LAST PLAYED", 14, false);
        }
        if cols.added {
            add(h, SortKey::Added, "ADDED", 10, false);
        }
        if cols.quality {
            add(h, SortKey::Quality, "QUALITY", 11, false);
        }
        add(h, SortKey::Duration, "TIME", 5, true);
        *self.header_labels.borrow_mut() = labels;
        let tail = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        // The row's like, info and ⋯ buttons, with the spacing between them.
        tail.set_size_request(28 * 3 + 12 * 2, -1);
        h.append(&tail);

        // Right-click: choose the optional columns.
        let menu = gtk::GestureClick::new();
        menu.set_button(3);
        let app_w = Rc::downgrade(app);
        let h2 = h.clone();
        menu.connect_pressed(move |_, _, x, y| {
            if let Some(app) = app_w.upgrade() {
                column_menu(&app, &h2, x, y);
            }
        });
        h.add_controller(menu);
        h.set_tooltip_text(Some("Click a column to sort · right-click to choose columns"));
    }
}

fn column_menu(app: &Rc<App>, anchor: &gtk::Box, x: f64, y: f64) {
    let pop = gtk::Popover::new();
    pop.add_css_class("sn-menu");
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    b.append(&label("Columns", "sn-menu-head"));
    let cols = app.settings.borrow().columns;
    type Toggle = fn(&mut Columns, bool);
    let items: [(&str, bool, Toggle); 4] = [
        ("Plays", cols.plays, |c, v| c.plays = v),
        ("Last played", cols.last_played, |c, v| c.last_played = v),
        ("Added", cols.added, |c, v| c.added = v),
        ("Quality", cols.quality, |c, v| c.quality = v),
    ];
    for (name, on, set) in items {
        let c = gtk::CheckButton::with_label(name);
        c.set_active(on);
        let app = Rc::downgrade(app);
        c.connect_toggled(move |c| {
            if let Some(app) = app.upgrade() {
                set(&mut app.settings.borrow_mut().columns, c.is_active());
                app.save_settings();
                app.refresh();
            }
        });
        b.append(&c);
    }
    pop.set_child(Some(&b));
    pop.set_parent(anchor);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    pop.popup();
}

// -------------------------------------------------------------------------------- rows

/// What a drag carries: track ids, and (from a playlist) which entries they are.
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct DragPayload {
    pub tracks: Vec<i64>,
    pub playlist: Option<i64>,
    pub entries: Vec<(usize, String)>,
}

pub const DRAG_PREFIX: &str = "vinile-drag:";

impl DragPayload {
    pub fn parse(s: &str) -> Option<DragPayload> {
        serde_json::from_str(s.strip_prefix(DRAG_PREFIX)?).ok()
    }
}

pub struct TrackRow {
    root: gtk::Widget,
    num: gtk::Label,
    pic: gtk::Image,
    /// Play over the cover (Pause on the playing track).
    play: gtk::Button,
    title: gtk::Label,
    artist: gtk::Label,
    album: gtk::Label,
    plays: gtk::Label,
    last: gtk::Label,
    added: gtk::Label,
    quality: gtk::Label,
    dur: gtk::Label,
    like: gtk::Button,
    bound: RefCell<Option<(Rc<Section>, usize)>>,
    pos: Cell<u32>,
    page: Weak<PageList>,
    /// The list item the row is in: it has the focus, so it carries what a screen reader says.
    item: glib::WeakRef<gtk::ListItem>,
}

impl Recyclable for TrackRow {
    fn root(&self) -> &gtk::Widget {
        &self.root
    }
}

fn links(items: &[(String, String)]) -> String {
    items
        .iter()
        .map(|(href, name)| format!("<a href=\"{href}\">{}</a>", glib::markup_escape_text(name)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Width of the "#" column.
const NUM_PX: i32 = 28;

/// Pixel width of a fixed column sized for `chars` characters of row text.
fn col_px(chars: i32) -> i32 {
    chars * 8 + 4
}

impl TrackRow {
    pub fn new(app: &Rc<App>, pl: &Rc<PageList>) -> Rc<TrackRow> {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("sn-trow");
        let num = label("", "sn-num");
        num.set_xalign(1.0);
        num.set_size_request(NUM_PX, -1);
        row.append(&num);
        let cov = gtk::Overlay::new();
        let pic = gtk::Image::new();
        pic.set_pixel_size(36);
        pic.set_overflow(gtk::Overflow::Hidden);
        pic.add_css_class("sn-cover");
        pic.set_valign(gtk::Align::Center);
        cov.set_child(Some(&pic));
        let hp = gtk::Button::from_icon_name("media-playback-start-symbolic");
        hp.add_css_class("sn-hover-play");
        hp.set_tooltip_text(Some("Play"));
        hp.set_focus_on_click(false);
        // The row is one stop for Tab: Enter plays it, its menu (Menu key) has the rest. Not
        // `can_focus`: Tab never looks inside (a label with links would take the key and stay).
        hp.set_can_focus(false);
        cov.add_overlay(&hp);
        cov.set_valign(gtk::Align::Center);
        row.append(&cov);
        let text_cols = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        text_cols.set_homogeneous(true);
        text_cols.set_hexpand(true);
        let title = ellipsized("", "sn-row-title");
        title.set_width_chars(1);
        text_cols.append(&title);
        let artist = ellipsized("", "sn-row-sub");
        artist.set_width_chars(1);
        artist.set_halign(gtk::Align::Fill);
        text_cols.append(&artist);
        let album = ellipsized("", "sn-row-sub");
        album.set_width_chars(1);
        text_cols.append(&album);
        row.append(&text_cols);
        let col = |chars: i32, right: bool| {
            let l = label("", "sn-dur");
            l.set_size_request(col_px(chars), -1);
            l.set_ellipsize(gtk::pango::EllipsizeMode::End);
            if right {
                l.set_xalign(1.0);
            }
            l
        };
        let plays = col(5, true);
        let last = col(14, false);
        let added = col(10, false);
        let quality = col(11, false);
        for l in [&plays, &last, &added, &quality] {
            row.append(l);
        }
        let dur = col(5, true);
        row.append(&dur);
        let like = gtk::Button::from_icon_name("vinile-heart-symbolic");
        like.add_css_class("sn-like");
        like.set_valign(gtk::Align::Center);
        like.set_focus_on_click(false);
        row.append(&like);
        let info = icon_button("vinile-info-symbolic", "Track info", &["small", "sn-rowinfo"]);
        row.append(&info);
        let more = icon_button("view-more-symbolic", "More", &["small", "sn-rowinfo"]);
        row.append(&more);
        for w in [like.upcast_ref::<gtk::Widget>(), info.upcast_ref(), more.upcast_ref(), artist.upcast_ref(), album.upcast_ref()] {
            w.set_can_focus(false);
        }

        let r = Rc::new(TrackRow {
            root: row.clone().upcast(),
            num,
            pic,
            play: hp.clone(),
            title,
            artist: artist.clone(),
            album: album.clone(),
            plays,
            last,
            added,
            quality,
            dur,
            like: like.clone(),
            bound: RefCell::new(None),
            pos: Cell::new(0),
            page: Rc::downgrade(pl),
            item: glib::WeakRef::new(),
        });

        let w = Rc::downgrade(&r);
        hp.connect_clicked(move |_| {
            let Some(r) = w.upgrade() else { return };
            let Some((s, i)) = r.bound.borrow().clone() else { return };
            match s.app.upgrade() {
                Some(app) if r.is_loaded(&app) => app.player().send(vinile_playback::engine::Command::PlayPause),
                _ => s.play_from(i),
            }
        });
        let (w, a) = (Rc::downgrade(&r), Rc::downgrade(app));
        like.connect_clicked(move |_| {
            if let (Some(r), Some(app)) = (w.upgrade(), a.upgrade())
                && let Some(t) = r.track() {
                    let liked = app.store().liked(t);
                    app.set_like(&[t], !liked);
                }
        });
        let (w, a) = (Rc::downgrade(&r), Rc::downgrade(app));
        info.connect_clicked(move |_| {
            if let (Some(r), Some(app)) = (w.upgrade(), a.upgrade())
                && let Some(t) = r.track() {
                    app.show_info(Some(t));
                }
        });
        let (w, a) = (Rc::downgrade(&r), Rc::downgrade(app));
        more.connect_clicked(move |b| {
            if let (Some(r), Some(app)) = (w.upgrade(), a.upgrade()) {
                r.open_menu(&app, b.upcast_ref(), None);
            }
        });
        for l in [&artist, &album] {
            let a = Rc::downgrade(app);
            l.connect_activate_link(move |_, uri| {
                if let Some(app) = a.upgrade() {
                    app.open_uri(uri);
                }
                glib::Propagation::Stop
            });
        }

        // Right-click menu.
        let click = gtk::GestureClick::new();
        click.set_button(3);
        let (w, a) = (Rc::downgrade(&r), Rc::downgrade(app));
        click.connect_pressed(move |g, _, x, y| {
            if let (Some(r), Some(app)) = (w.upgrade(), a.upgrade()) {
                g.set_state(gtk::EventSequenceState::Claimed);
                r.open_menu(&app, &r.root, Some((x, y)));
            }
        });
        row.add_controller(click);

        // Drag rows (onto sidebar playlists, or within a playlist).
        let drag = gtk::DragSource::new();
        drag.set_actions(gdk::DragAction::COPY | gdk::DragAction::MOVE);
        let w = Rc::downgrade(&r);
        drag.connect_prepare(move |src, _, _| {
            let r = w.upgrade()?;
            let pl = r.page.upgrade()?;
            pl.ensure_selected(r.pos.get());
            let app = r.app_of()?;
            let store = app.store();
            let mut p = DragPayload::default();
            for (s, i) in pl.selected_rows() {
                let row = s.row(i);
                if let Some(t) = row.track {
                    p.tracks.push(store.tracks[t].id);
                }
                if let (Some(pid), Some(e)) = (s.playlist, row.entry) {
                    p.playlist = Some(pid);
                    p.entries.push((e, row.location.clone()));
                }
            }
            if let Some(tex) = r.track().and_then(|t| store.tracks[t].art.clone()).map(|a| a.thumb()) {
                src.set_icon(Some(&tex), 18, 18);
            }
            let text = format!("{DRAG_PREFIX}{}", serde_json::to_string(&p).ok()?);
            Some(gdk::ContentProvider::for_value(&text.to_value()))
        });
        row.add_controller(drag);

        // Drop onto a playlist's rows: insert (or move) at this position.
        let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY | gdk::DragAction::MOVE);
        let w = Rc::downgrade(&r);
        drop.connect_motion(move |_, _, y| {
            let Some(r) = w.upgrade() else { return gdk::DragAction::empty() };
            let Some((s, _)) = r.bound.borrow().clone() else { return gdk::DragAction::empty() };
            if s.playlist.is_none() || s.is_sorted() || s.filter_active() {
                return gdk::DragAction::empty();
            }
            let below = y > r.root.height() as f64 / 2.0;
            toggle_class(&r.root, "drop-above", !below);
            toggle_class(&r.root, "drop-below", below);
            gdk::DragAction::MOVE
        });
        let w = Rc::downgrade(&r);
        drop.connect_leave(move |_| {
            if let Some(r) = w.upgrade() {
                r.root.remove_css_class("drop-above");
                r.root.remove_css_class("drop-below");
            }
        });
        let w = Rc::downgrade(&r);
        drop.connect_drop(move |_, v, _, y| {
            let Some(r) = w.upgrade() else { return false };
            r.root.remove_css_class("drop-above");
            r.root.remove_css_class("drop-below");
            let (Some(app), Some((s, i))) = (r.app_of(), r.bound.borrow().clone()) else { return false };
            let (Some(pid), Some(entry)) = (s.playlist, s.row(i).entry) else { return false };
            if s.is_sorted() || s.filter_active() {
                return false;
            }
            let Some(p) = v.get::<String>().ok().and_then(|t| DragPayload::parse(&t)) else { return false };
            let at = entry + usize::from(y > r.root.height() as f64 / 2.0);
            if p.playlist == Some(pid) && !p.entries.is_empty() {
                app.move_in_playlist(pid, &p.entries, at);
            } else {
                app.add_ids_to_playlist(pid, &p.tracks, Some(at));
            }
            true
        });
        row.add_controller(drop);
        r
    }

    fn app_of(&self) -> Option<Rc<App>> {
        self.bound.borrow().as_ref().and_then(|(s, _)| s.app.upgrade())
    }

    fn track(&self) -> Option<usize> {
        self.bound.borrow().as_ref().and_then(|(s, i)| s.row(*i).track)
    }

    /// The playlist entry the row shows (in a playlist).
    pub fn entry(&self) -> Option<usize> {
        self.bound.borrow().as_ref().and_then(|(s, i)| s.row(*i).entry)
    }

    /// The row's menu, from the Menu key or Shift+F10.
    pub fn menu_from_keyboard(&self, app: &Rc<App>) {
        self.open_menu(app, &self.root, None);
    }

    /// Alt+↑ / Alt+↓ in a playlist: move the selected rows one place (`by` is -1 or 1), and
    /// keep them selected and focused on the rebuilt page. False when the row can't move.
    pub fn move_by(&self, app: &Rc<App>, by: i32) -> bool {
        let Some((s, _)) = self.bound.borrow().clone() else { return false };
        let Some(pid) = s.playlist else { return false };
        if s.is_sorted() || s.filter_active() {
            app.toast("To move tracks, show the playlist in its own order (no sort, no filter)");
            return true;
        }
        let Some(pl) = self.page.upgrade() else { return false };
        pl.ensure_selected(self.pos.get());
        let mut entries: Vec<(usize, String)> = pl
            .selected_rows()
            .iter()
            .filter(|(rs, _)| Rc::ptr_eq(rs, &s))
            .filter_map(|(rs, i)| {
                let r = rs.row(*i);
                r.entry.map(|e| (e, r.location))
            })
            .collect();
        entries.sort();
        let (Some(&(lo, _)), Some(&(hi, _))) = (entries.first(), entries.last()) else { return false };
        let n = s.all.len();
        let at = if by < 0 {
            if lo == 0 {
                return true;
            }
            lo - 1
        } else {
            if hi + 1 >= n {
                return true;
            }
            hi + 2
        };
        // Where the block lands: `at` counts the entries before the move.
        let start = at - entries.iter().filter(|(e, _)| *e < at).count();
        let moved: Vec<usize> = (start..start + entries.len()).collect();
        app.move_in_playlist(pid, &entries, at);
        if let Some(pl) = app.page_list() {
            glib::idle_add_local_once(move || pl.focus_entries(&moved));
        }
        true
    }

    fn open_menu(&self, app: &Rc<App>, anchor: &gtk::Widget, at: Option<(f64, f64)>) {
        let Some(pl) = self.page.upgrade() else { return };
        pl.ensure_selected(self.pos.get());
        let rows = pl.selected_rows();
        crate::menu::track_menu(app, &rows, anchor, at);
    }

    pub fn bind(&self, app: &Rc<App>, sec: &Rc<Section>, i: usize, li: &gtk::ListItem) {
        *self.bound.borrow_mut() = Some((sec.clone(), i));
        self.pos.set(li.position());
        self.item.set(Some(li));
        let store = app.store();
        let cols = app.settings.borrow().columns;
        let row = sec.row(i);
        self.num.set_text(&(i + 1).to_string());
        self.album.set_visible(sec.show_album);
        self.plays.set_visible(cols.plays);
        self.last.set_visible(cols.last_played);
        self.added.set_visible(cols.added);
        self.quality.set_visible(cols.quality);
        let Some(t) = row.track else {
            // A playlist entry whose file is not in the library: shown, kept, not playable.
            let name = std::path::Path::new(&row.location)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or(row.location.clone());
            set_cover(&self.pic, None, 36);
            self.title.set_text(&name);
            self.artist.set_text("Missing file");
            self.album.set_text("");
            for l in [&self.plays, &self.last, &self.added, &self.quality, &self.dur] {
                l.set_text("");
            }
            self.root.add_css_class("missing");
            self.like.set_visible(false);
            self.root.set_tooltip_text(Some(&format!("Not found in the library: {}", row.location)));
            self.speak(&format!("{name}, missing file"));
            self.show_play(app);
            return;
        };
        self.root.remove_css_class("missing");
        self.root.set_tooltip_text(None);
        self.like.set_visible(true);
        let tr = &store.tracks[t];
        set_cover(&self.pic, tr.art.as_ref(), 36);
        self.title.set_text(&tr.title);
        let credits: Vec<(String, String)> = if tr.credits.len() > 1 || tr.credits.first().is_some_and(|c| c.1 != tr.artist) {
            tr.credits.iter().map(|(id, n)| (format!("artist:{id}"), n.clone())).collect()
        } else {
            tr.credits.iter().map(|(id, _)| (format!("artist:{id}"), tr.artist.clone())).collect()
        };
        if credits.is_empty() {
            self.artist.set_text(&tr.artist);
        } else {
            self.artist.set_markup(&links(&credits));
        }
        match tr.album.map(|a| store.albums[a].id) {
            Some(aid) if !tr.album_title.is_empty() => {
                self.album.set_markup(&links(&[(format!("album:{aid}"), tr.album_title.clone())]))
            }
            _ => self.album.set_text(&tr.album_title),
        }
        // Links in a label make it a stop for Tab; the row's menu has "Go to artist / album".
        self.artist.set_focusable(false);
        self.album.set_focusable(false);
        self.dur.set_text(&fmt_duration(tr.duration));
        if cols.plays {
            let n = store.plays(t);
            self.plays.set_text(&if n > 0 { n.to_string() } else { String::new() });
        }
        if cols.last_played {
            self.last.set_text(&store.last_played(t).map(fmt_when).unwrap_or_default());
        }
        if cols.added {
            self.added.set_text(&fmt_when(tr.added_at * 1000));
        }
        if cols.quality {
            self.quality.set_text(&tr.short_quality());
        }
        drop(store);
        self.refresh_state(app);
    }

    /// The row's track is the one in the player (playing or paused).
    fn is_loaded(&self, app: &App) -> bool {
        self.track().and_then(|t| app.store().tracks.get(t).map(|t| t.id)).is_some_and(|id| app.now_playing() == Some(id))
    }

    /// The button over the cover: Pause while the row's track plays.
    pub fn show_play(&self, app: &App) {
        let pause = app.is_playing() && self.is_loaded(app);
        self.play.set_icon_name(if pause { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
        self.play.set_tooltip_text(Some(if pause { "Pause" } else { "Play" }));
    }

    /// The playing mark and the like button (they change without the row being rebound).
    pub fn refresh_state(&self, app: &App) {
        self.show_play(app);
        let Some(t) = self.track() else {
            toggle_class(&self.title, "playing", false);
            toggle_class(&self.num, "playing", false);
            return;
        };
        let store = app.store();
        let Some(tr) = store.tracks.get(t) else { return };
        let playing = app.now_playing() == Some(tr.id);
        toggle_class(&self.title, "playing", playing);
        toggle_class(&self.num, "playing", playing);
        let liked = store.liked(t);
        self.like.set_icon_name(if liked { "vinile-heart-filled-symbolic" } else { "vinile-heart-symbolic" });
        self.like.set_tooltip_text(Some(if liked { "Remove like" } else { "Like" }));
        toggle_class(&self.like, "liked", liked);
        // What a screen reader says for the row: "Eres, Café Tacvba, Cuatro, 4:31, liked".
        let mut text = vec![tr.title.clone()];
        if !tr.artist.is_empty() {
            text.push(tr.artist.clone());
        }
        if self.album.is_visible() && !tr.album_title.is_empty() {
            text.push(tr.album_title.clone());
        }
        text.push(fmt_duration(tr.duration));
        if liked {
            text.push("liked".into());
        }
        if playing {
            text.push("playing".into());
        }
        drop(store);
        self.speak(&text.join(", "));
    }

    /// Name the list item this row is in (the item has the focus, not the row). Through the
    /// `gtk::ListItem`: naming its widget directly upsets GTK's list (warnings, then a crash).
    fn speak(&self, text: &str) {
        if let Some(li) = self.item.upgrade() {
            li.set_accessible_label(text);
        }
    }
}

/// Route for an `artist:ID` / `album:ID` / `genre:ID` / `playlist:ID` link.
pub fn route_for(uri: &str) -> Option<Route> {
    let (kind, id) = uri.split_once(':')?;
    let id: i64 = id.parse().ok()?;
    Some(match kind {
        "artist" => Route::Artist(id),
        "album" => Route::Album(id),
        "genre" => Route::Genre(id),
        "playlist" => Route::Playlist(id),
        _ => return None,
    })
}

/// The link form of a route (the inverse of [`route_for`]).
pub fn uri_for(r: &Route) -> String {
    match r {
        Route::Artist(id) => format!("artist:{id}"),
        Route::Album(id) => format!("album:{id}"),
        Route::Genre(id) => format!("genre:{id}"),
        Route::Playlist(id) => format!("playlist:{id}"),
        _ => String::new(),
    }
}
