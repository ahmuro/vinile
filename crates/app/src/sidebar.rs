//! The left sidebar: Back/Forward, the main places, the library, and the playlists (each one a
//! drop target for tracks).

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::app::App;
use crate::nav::Route;
use crate::table::DragPayload;
use crate::widgets::{cover, ellipsized, icon_button, label, mosaic, plural};

thread_local! {
    /// The last press on a playlist in the sidebar: which one, and its event time (ms).
    static LAST_PRESS: Cell<Option<(i64, u32)>> = const { Cell::new(None) };
}

/// A press on playlist `id` (index `i` in the store) at event time `time` (ms): the second
/// of a double-click plays it. Counted by the presses' own times, not when they are handled:
/// the first click opens the playlist, a long one takes a while to draw, and the second press
/// waits for that.
pub(crate) fn playlist_pressed(app: &Rc<App>, id: i64, i: usize, time: u32) {
    let within = gtk::Settings::default().map_or(400, |s| s.gtk_double_click_time()).max(1) as u32;
    let last = LAST_PRESS.with(|c| c.replace(Some((id, time))));
    if !last.is_some_and(|(was, t)| was == id && time.wrapping_sub(t) <= within) {
        return;
    }
    LAST_PRESS.with(|c| c.set(None));
    // After the press is handled (playing rebuilds the sidebar, this button with it).
    let a = Rc::downgrade(app);
    glib::idle_add_local_once(move || {
        if let Some(app) = a.upgrade() {
            let (ctx, tracks) = crate::cards::CardKind::Playlist.tracks(&app, i);
            app.play(&ctx, &tracks, 0, false);
        }
    });
}

/// Which page makes a sidebar entry the current one.
type IsCurrent = Box<dyn Fn(&Route) -> bool>;

/// The parts of the sidebar a page change updates in place: Back/Forward and which entry is
/// current. Rebuilding the sidebar instead would drop the second press of a double-click:
/// GTK keeps sending pointer events to the widget it last saw under the pointer (now gone)
/// until the next frame, and a long page takes a while to draw.
struct Parts {
    back: glib::WeakRef<gtk::Button>,
    fwd: glib::WeakRef<gtk::Button>,
    entries: Vec<(glib::WeakRef<gtk::Button>, IsCurrent)>,
}

thread_local! {
    static PARTS: std::cell::RefCell<Option<Parts>> = const { std::cell::RefCell::new(None) };
}

/// The page changed: mark the current entry and update Back/Forward (no rebuild).
pub fn route_changed(app: &Rc<App>) {
    let route = app.route();
    PARTS.with(|p| {
        let p = p.borrow();
        let Some(p) = p.as_ref() else { return };
        if let Some(b) = p.back.upgrade() {
            b.set_sensitive(app.can_back());
        }
        if let Some(b) = p.fwd.upgrade() {
            b.set_sensitive(app.can_forward());
        }
        for (b, is_current) in &p.entries {
            if let Some(b) = b.upgrade() {
                crate::widgets::toggle_class(&b, "current", is_current(&route));
            }
        }
    });
}

fn nav(app: &Rc<App>, icon: &str, text: &str, to: Route, is_current: IsCurrent, entries: &mut Vec<(glib::WeakRef<gtk::Button>, IsCurrent)>) -> gtk::Button {
    let b = gtk::Button::new();
    b.add_css_class("sn-nav");
    if is_current(&app.route()) {
        b.add_css_class("current");
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.append(&gtk::Image::from_icon_name(icon));
    row.append(&label(text, ""));
    b.set_child(Some(&row));
    b.set_focus_on_click(false);
    let a = Rc::downgrade(app);
    b.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.go(to.clone());
        }
    });
    entries.push((b.downgrade(), is_current));
    b
}

pub fn build(app: &Rc<App>) -> gtk::Widget {
    let route = app.route();
    let side = gtk::Box::new(gtk::Orientation::Vertical, 1);
    side.add_css_class("sn-sidebar");
    side.set_size_request(232, -1);
    // Children that expand (the section header) must not make the sidebar grow.
    side.set_hexpand(false);

    let top = gtk::WindowHandle::new();
    let topbox = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    topbox.add_css_class("sn-topnav");
    let back = icon_button("go-previous-symbolic", "Back (Alt+←)", &[]);
    back.set_sensitive(app.can_back());
    let a = Rc::downgrade(app);
    back.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.back();
        }
    });
    topbox.append(&back);
    let fwd = icon_button("go-next-symbolic", "Forward (Alt+→)", &[]);
    fwd.set_sensitive(app.can_forward());
    let a = Rc::downgrade(app);
    fwd.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.forward();
        }
    });
    topbox.append(&fwd);
    top.set_child(Some(&topbox));
    side.append(&top);

    let mut entries: Vec<(glib::WeakRef<gtk::Button>, IsCurrent)> = Vec::new();
    let e = &mut entries;
    side.append(&nav(app, "user-home-symbolic", "Home", Route::Home, Box::new(|r| *r == Route::Home), e));
    side.append(&nav(app, "system-search-symbolic", "Search", Route::Search, Box::new(|r| *r == Route::Search), e));
    side.append(&nav(app, "document-open-recent-symbolic", "Recents", Route::Recents, Box::new(|r| *r == Route::Recents), e));
    side.append(&nav(app, "vinile-insights-symbolic", "Insights", Route::Insights, Box::new(|r| *r == Route::Insights), e));
    side.append(&nav(app, "emblem-system-symbolic", "Settings", Route::Settings, Box::new(|r| *r == Route::Settings), e));

    side.append(&label("LIBRARY", "sn-section"));
    side.append(&nav(app, "vinile-track-symbolic", "Tracks", Route::Tracks, Box::new(|r| *r == Route::Tracks), e));
    side.append(&nav(app, "vinile-album-symbolic", "Albums", Route::Albums, Box::new(|r| matches!(r, Route::Albums | Route::Album(_))), e));
    side.append(&nav(app, "vinile-artist-symbolic", "Artists", Route::Artists, Box::new(|r| matches!(r, Route::Artists | Route::Artist(_))), e));
    side.append(&nav(app, "vinile-genre-symbolic", "Genres", Route::Genres, Box::new(|r| matches!(r, Route::Genres | Route::Genre(_))), e));
    side.append(&nav(app, "vinile-generated-symbolic", "Explore", Route::Explore, Box::new(|r| matches!(r, Route::Explore | Route::Mix(_))), e));

    let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let l = label("PLAYLISTS", "sn-section");
    l.set_hexpand(true);
    head.append(&l);
    let sort = icon_button("view-sort-ascending-symbolic", "Sort playlists", &["small", "sn-section-btn"]);
    let a = Rc::downgrade(app);
    sort.connect_clicked(move |b| {
        if let Some(app) = a.upgrade() {
            crate::menu::playlist_sort_menu(&app, b.upcast_ref());
        }
    });
    head.append(&sort);
    let add = icon_button("list-add-symbolic", "New playlist", &["small", "sn-section-btn"]);
    let a = Rc::downgrade(app);
    add.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            crate::dialogs::new_playlist(&app, Vec::new());
        }
    });
    head.append(&add);
    side.append(&head);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 1);
    let store = app.store();
    let (playing_ctx, is_playing) = (app.playing_context(), app.is_playing());
    let order = app.playlist_order();
    let ids: Rc<Vec<i64>> = Rc::new(order.iter().map(|&i| store.playlists[i].id).collect());
    for i in order {
        let p = &store.playlists[i];
        let b = gtk::Button::new();
        b.add_css_class("sn-pl");
        b.set_focus_on_click(false);
        if route == Route::Playlist(p.id) {
            b.add_css_class("current");
        }
        let pid = p.id;
        entries.push((b.downgrade(), Box::new(move |r| *r == Route::Playlist(pid))));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let pic = gtk::Overlay::new();
        match &p.cover {
            Some(c) => pic.set_child(Some(&cover(Some(c), 36, "r4"))),
            None => pic.set_child(Some(&mosaic(&p.mosaic, 36))),
        }
        // The playlist the player is on: highlighted, with a mark over its cover.
        if playing_ctx.as_deref() == Some(format!("playlist:{}", p.id).as_str()) {
            b.add_css_class("playing");
            let mark = gtk::Image::from_icon_name(if is_playing { "audio-volume-high-symbolic" } else { "media-playback-pause-symbolic" });
            mark.add_css_class("sn-pl-mark");
            mark.set_tooltip_text(Some(if is_playing { "Playing" } else { "Paused" }));
            pic.add_overlay(&mark);
        }
        pic.set_valign(gtk::Align::Center);
        row.append(&pic);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_valign(gtk::Align::Center);
        text.append(&ellipsized(&p.title, "sn-pl-title"));
        text.append(&ellipsized(&format!("Playlist · {}", plural(p.entries.len(), "track", "tracks")), "sn-pl-sub"));
        row.append(&text);
        b.set_child(Some(&row));
        b.set_tooltip_text(Some(&p.file));
        let state = if !b.has_css_class("playing") { "" } else if is_playing { ", playing" } else { ", paused" };
        crate::a11y::name(&b, &format!("{}, playlist, {}{state}", p.title, plural(p.entries.len(), "track", "tracks")));
        // A click opens the playlist, a double-click plays it.
        let (a, id) = (Rc::downgrade(app), p.id);
        b.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                app.go(Route::Playlist(id));
            }
        });
        let press = gtk::GestureClick::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let a = Rc::downgrade(app);
        press.connect_pressed(move |g, _, _, _| {
            if let Some(app) = a.upgrade() {
                playlist_pressed(&app, id, i, g.current_event_time());
            }
        });
        b.add_controller(press);
        let menu = gtk::GestureClick::new();
        menu.set_button(3);
        let a = Rc::downgrade(app);
        menu.connect_pressed(move |g, _, x, y| {
            if let (Some(app), Some(w)) = (a.upgrade(), g.widget()) {
                crate::menu::sidebar_playlist_menu(&app, id, &w, Some((x, y)));
            }
        });
        b.add_controller(menu);
        // From the keyboard: its menu, and Alt+↑ / Alt+↓ moves it (as a drag does).
        let a = Rc::downgrade(app);
        crate::a11y::on_menu_key(&b, move |w| {
            if let Some(app) = a.upgrade() {
                crate::menu::sidebar_playlist_menu(&app, id, w, None);
            }
        });
        let (a, ids) = (Rc::downgrade(app), ids.clone());
        crate::a11y::on_move_keys(&b, move |by| {
            let Some(app) = a.upgrade() else { return };
            let Some(k) = ids.iter().position(|&x| x == id) else { return };
            let Some(&target) = (if by < 0 { k.checked_sub(1).and_then(|k| ids.get(k)) } else { ids.get(k + 1) }) else { return };
            glib::idle_add_local_once(move || app.move_playlist(id, target, by > 0));
        });
        // Drop tracks on a playlist to add them at the end.
        let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY);
        let a = Rc::downgrade(app);
        drop.connect_drop(move |_, v, _, _| {
            let (Some(app), Some(p)) = (a.upgrade(), v.get::<String>().ok().and_then(|t| DragPayload::parse(&t))) else {
                return false;
            };
            if p.playlist == Some(id) {
                return false;
            }
            app.add_ids_to_playlist(id, &p.tracks, None);
            true
        });
        let bw = b.downgrade();
        drop.connect_enter(move |_, _, _| {
            if let Some(b) = bw.upgrade() {
                b.add_css_class("drop-into");
            }
            gdk::DragAction::COPY
        });
        let bw = b.downgrade();
        drop.connect_leave(move |_| {
            if let Some(b) = bw.upgrade() {
                b.remove_css_class("drop-into");
            }
        });
        b.add_controller(drop);
        // Drag a playlist up or down to arrange the list (it switches to the custom order).
        // Its own drag type, so dropping tracks on a playlist still adds them.
        let src = gtk::DragSource::new();
        src.set_actions(gdk::DragAction::MOVE);
        src.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&id.to_value())));
        let bw = b.downgrade();
        src.connect_drag_begin(move |s, _| {
            if let Some(b) = bw.upgrade() {
                s.set_icon(Some(&gtk::WidgetPaintable::new(Some(&b))), 24, 18);
                b.add_css_class("dragging");
            }
        });
        let bw = b.downgrade();
        src.connect_drag_end(move |_, _, _| {
            if let Some(b) = bw.upgrade() {
                b.remove_css_class("dragging");
            }
        });
        b.add_controller(src);
        let arrange = gtk::DropTarget::new(glib::Type::I64, gdk::DragAction::MOVE);
        let bw = b.downgrade();
        arrange.connect_motion(move |_, _, y| {
            if let Some(b) = bw.upgrade() {
                let after = y > f64::from(b.height()) / 2.0;
                crate::widgets::toggle_class(&b, "drop-after", after);
                crate::widgets::toggle_class(&b, "drop-before", !after);
            }
            gdk::DragAction::MOVE
        });
        let bw = b.downgrade();
        arrange.connect_leave(move |_| {
            if let Some(b) = bw.upgrade() {
                b.remove_css_class("drop-after");
                b.remove_css_class("drop-before");
            }
        });
        let (a, bw) = (Rc::downgrade(app), b.downgrade());
        arrange.connect_drop(move |_, v, _, y| {
            let (Some(app), Some(b), Ok(moved)) = (a.upgrade(), bw.upgrade(), v.get::<i64>()) else { return false };
            b.remove_css_class("drop-after");
            b.remove_css_class("drop-before");
            if moved == id {
                return false;
            }
            let after = y > f64::from(b.height()) / 2.0;
            // After the drop has finished (the sidebar is rebuilt).
            glib::idle_add_local_once(move || app.move_playlist(moved, id, after));
            true
        });
        b.add_controller(arrange);
        list.append(&b);
    }
    if store.playlists.is_empty() {
        let l = label("No playlists yet. Use + to make one; it is saved as an .m3u8 file in your music folder.", "sn-pl-sub");
        l.set_wrap(true);
        l.set_margin_start(14);
        l.set_margin_end(14);
        list.append(&l);
    }
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&list));
    scroll.add_css_class("sn-pl-scroll");
    side.append(&scroll);

    PARTS.with(|p| *p.borrow_mut() = Some(Parts { back: back.downgrade(), fwd: fwd.downgrade(), entries }));
    if app.scanning.get() {
        let s = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        s.add_css_class("sn-scanning");
        let sp = adw::Spinner::new();
        s.append(&sp);
        s.append(&label("Reading your music folder…", "sn-pl-sub"));
        side.append(&s);
    }
    side.upcast()
}
