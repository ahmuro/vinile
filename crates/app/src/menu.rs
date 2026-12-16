//! Context menus (right-click or ⋯) for tracks, cards and playlists.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::app::App;
use crate::cards::CardKind;
use crate::nav::Route;
use crate::table::Section;

/// Icons for menu items, by label. GTK's popover menus show an item's icon only when it has no
/// label, so the icons are added to the built items (see [`add_icon_slots`]).
fn item_icon(label: &str) -> Option<&'static str> {
    Some(match label {
        "Play next" => "vinile-play-next-symbolic",
        "Add to queue" => "vinile-queue-add-symbolic",
        "Add to playlist" | "Save as playlist…" => "vinile-playlist-symbolic",
        "Start radio" => "vinile-radio-symbolic",
        l if l.starts_with("Start ") && l.ends_with(" radio") => "vinile-radio-symbolic",
        "Like" => "vinile-heart-symbolic",
        "Remove like" => "vinile-heart-filled-symbolic",
        "Open containing folder" => "folder-open-symbolic",
        "Remove from playlist" | "Remove from Continue playing" => "vinile-list-remove-symbolic",
        _ => return None,
    })
}

/// Give every item of a built popover menu an icon slot before its label (empty when the item
/// has no icon), so all labels line up, as in macOS menus. Returns the added images: they are
/// not the items' own children, so they are taken out again when the menu closes.
fn add_icon_slots(w: &gtk::Widget, added: &mut Vec<gtk::Widget>, checked: Option<&str>) {
    if w.css_name() == "modelbutton" {
        // The title of a submenu page: its back arrow takes the icon column and its label (GTK
        // centres it) starts where the other labels do.
        if w.has_css_class("title") {
            let mut c = w.first_child();
            while let Some(ch) = c {
                if let Some(l) = ch.downcast_ref::<gtk::Label>() {
                    l.set_halign(gtk::Align::Start);
                    l.set_xalign(0.0);
                }
                c = ch.next_sibling();
            }
        } else {
            let text = w.property::<Option<String>>("text").unwrap_or_default();
            // Playlist names (Add to playlist ▸) never take an icon, whatever they are called.
            let is_playlist = w.property::<Option<String>>("action-name").as_deref() == Some("m.add-to");
            let icon = if checked == Some(text.as_str()) {
                Some("object-select-symbolic")
            } else if is_playlist {
                None
            } else {
                item_icon(&text)
            };
            let img = match icon {
                Some(i) => gtk::Image::from_icon_name(i),
                None => gtk::Image::new(),
            };
            img.set_pixel_size(16);
            img.set_size_request(16, 16);
            img.add_css_class("sn-menu-icon");
            img.insert_after(w, None::<&gtk::Widget>);
            added.push(img.upcast());
        }
        return;
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        add_icon_slots(&ch, added, checked);
        c = ch.next_sibling();
    }
}

/// The submenus' popovers inside a nested popover menu.
fn nested_menus(w: &gtk::Widget) -> Vec<gtk::PopoverMenu> {
    let mut out = Vec::new();
    let mut c = w.first_child();
    while let Some(ch) = c {
        if let Some(p) = ch.downcast_ref::<gtk::PopoverMenu>() {
            out.push(p.clone());
        }
        out.extend(nested_menus(&ch));
        c = ch.next_sibling();
    }
    out
}

/// Show `menu` as a popover on `anchor` with the actions in `group` (prefix `m`).
pub fn popup(anchor: &gtk::Widget, menu: &gio::Menu, group: &gio::SimpleActionGroup, at: Option<(f64, f64)>) -> gtk::PopoverMenu {
    popup_checked(anchor, menu, group, at, None)
}

/// [`popup`], with a check mark in the icon column of the item labelled `checked`.
pub fn popup_checked(anchor: &gtk::Widget, menu: &gio::Menu, group: &gio::SimpleActionGroup, at: Option<(f64, f64)>, checked: Option<&str>) -> gtk::PopoverMenu {
    anchor.insert_action_group("m", Some(group));
    // Submenus open beside the menu (not in its place): the menu doesn't change size, so a
    // menu that opens upwards doesn't jump.
    let pop = gtk::PopoverMenu::from_model_full(menu, gtk::PopoverMenuFlags::NESTED);
    pop.add_css_class("sn-menu");
    pop.set_has_arrow(false);
    for sub in nested_menus(pop.upcast_ref()) {
        sub.add_css_class("sn-menu");
        sub.set_has_arrow(false);
    }
    pop.set_parent(anchor);
    if let Some((x, y)) = at {
        pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    }
    pop.set_halign(gtk::Align::Start);
    let mut added = Vec::new();
    add_icon_slots(pop.upcast_ref(), &mut added, checked);
    pop.connect_closed(move |p| {
        let p = p.clone();
        let added = added.clone();
        glib::idle_add_local_once(move || {
            for w in added {
                w.unparent();
            }
            p.unparent();
        });
    });
    pop.popup();
    pop
}

fn act(group: &gio::SimpleActionGroup, name: &str, f: impl Fn() + 'static) {
    let a = gio::SimpleAction::new(name, None);
    a.connect_activate(move |_, _| f());
    group.add_action(&a);
}

fn act_i64(group: &gio::SimpleActionGroup, name: &str, f: impl Fn(i64) + 'static) {
    let a = gio::SimpleAction::new(name, Some(glib::VariantTy::INT64));
    a.connect_activate(move |_, v| {
        if let Some(v) = v.and_then(|v| v.get::<i64>()) {
            f(v);
        }
    });
    group.add_action(&a);
}

fn item_i64(menu: &gio::Menu, label: &str, action: &str, v: i64) {
    let it = gio::MenuItem::new(Some(label), None);
    it.set_action_and_target_value(Some(action), Some(&v.to_variant()));
    menu.append_item(&it);
}

/// How the sidebar sorts playlists.
pub fn playlist_sort_menu(app: &Rc<App>, anchor: &gtk::Widget) {
    let group = gio::SimpleActionGroup::new();
    let menu = gio::Menu::new();
    menu.append(Some("Sort by name"), Some("m.by-name"));
    menu.append(Some("Custom order"), Some("m.custom"));
    let a = Rc::downgrade(app);
    act(&group, "by-name", move || {
        if let Some(app) = a.upgrade() {
            app.set_playlists_by_name(true);
        }
    });
    let a = Rc::downgrade(app);
    act(&group, "custom", move || {
        if let Some(app) = a.upgrade() {
            app.set_playlists_by_name(false);
        }
    });
    let by_name = app.settings.borrow().playlists_by_name;
    let pop = popup_checked(anchor, &menu, &group, None, Some(if by_name { "Sort by name" } else { "Custom order" }));
    pop.set_tooltip_text(Some("Drag a playlist to put it in your own order"));
}

/// "Play next / Add to queue / Add to playlist ▸" for a set of tracks.
fn queue_items(app: &Rc<App>, menu: &gio::Menu, group: &gio::SimpleActionGroup, tracks: &Rc<Vec<usize>>) {
    let s = gio::Menu::new();
    s.append(Some("Play next"), Some("m.play-next"));
    s.append(Some("Add to queue"), Some("m.add-queue"));
    menu.append_section(None, &s);
    let (a, t) = (Rc::downgrade(app), tracks.clone());
    act(group, "play-next", move || {
        if let Some(app) = a.upgrade() {
            app.play_next(&t);
        }
    });
    let (a, t) = (Rc::downgrade(app), tracks.clone());
    act(group, "add-queue", move || {
        if let Some(app) = a.upgrade() {
            app.add_to_queue(&t);
        }
    });
    let sub = gio::Menu::new();
    let new = gio::Menu::new();
    new.append(Some("New playlist…"), Some("m.new-playlist"));
    sub.append_section(None, &new);
    let lists = gio::Menu::new();
    let order = app.playlist_order();
    let store = app.store();
    for i in order {
        item_i64(&lists, &store.playlists[i].title, "m.add-to", store.playlists[i].id);
    }
    drop(store);
    sub.append_section(None, &lists);
    let s = gio::Menu::new();
    s.append_submenu(Some("Add to playlist"), &sub);
    menu.append_section(None, &s);
    let (a, t) = (Rc::downgrade(app), tracks.clone());
    act(group, "new-playlist", move || {
        if let Some(app) = a.upgrade() {
            crate::dialogs::new_playlist(&app, t.to_vec());
        }
    });
    let (a, t) = (Rc::downgrade(app), tracks.clone());
    act_i64(group, "add-to", move |pid| {
        if let Some(app) = a.upgrade() {
            app.add_to_playlist(pid, &t, None);
        }
    });
}

pub fn track_menu(app: &Rc<App>, rows: &[(Rc<Section>, usize)], anchor: &gtk::Widget, at: Option<(f64, f64)>) -> gtk::PopoverMenu {
    let store = app.store();
    let tracks: Rc<Vec<usize>> = Rc::new(rows.iter().filter_map(|(s, i)| s.row(*i).track).collect());
    let group = gio::SimpleActionGroup::new();
    let menu = gio::Menu::new();
    if !tracks.is_empty() {
        queue_items(app, &menu, &group, &tracks);
        radio_item(app, &menu, &group, crate::radio::Seed::Tracks(tracks.iter().map(|&t| store.tracks[t].id).collect()));
        let all_liked = tracks.iter().all(|&t| store.liked(t));
        let s = gio::Menu::new();
        s.append(Some(if all_liked { "Remove like" } else { "Like" }), Some("m.like"));
        menu.append_section(None, &s);
        let (a, t) = (Rc::downgrade(app), tracks.clone());
        act(&group, "like", move || {
            if let Some(app) = a.upgrade() {
                app.set_like(&t, !all_liked);
            }
        });
    }
    if tracks.len() == 1 {
        let t = tracks[0];
        let tr = &store.tracks[t];
        let s = gio::Menu::new();
        if let Some(al) = tr.album {
            item_i64(&s, "Go to album", "m.go-album", store.albums[al].id);
        }
        match tr.credits.len() {
            0 => {}
            1 => item_i64(&s, "Go to artist", "m.go-artist", tr.credits[0].0),
            _ => {
                let sub = gio::Menu::new();
                for (id, name) in &tr.credits {
                    item_i64(&sub, name, "m.go-artist", *id);
                }
                s.append_submenu(Some("Go to artist"), &sub);
            }
        }
        s.append(Some("Track info"), Some("m.info"));
        s.append(Some("Lyrics"), Some("m.lyrics"));
        menu.append_section(None, &s);
        let a = Rc::downgrade(app);
        act_i64(&group, "go-album", move |id| {
            if let Some(app) = a.upgrade() {
                app.go(Route::Album(id));
            }
        });
        let a = Rc::downgrade(app);
        act_i64(&group, "go-artist", move |id| {
            if let Some(app) = a.upgrade() {
                app.go(Route::Artist(id));
            }
        });
        let a = Rc::downgrade(app);
        act(&group, "info", move || {
            if let Some(app) = a.upgrade() {
                app.show_info(Some(t));
            }
        });
        let (a, id) = (Rc::downgrade(app), tr.id);
        act(&group, "lyrics", move || {
            if let Some(app) = a.upgrade() {
                app.player().show_lyrics(Some(id));
            }
        });
        let s = gio::Menu::new();
        s.append(Some("Open containing folder"), Some("m.open-folder"));
        s.append(Some("Copy path"), Some("m.copy-path"));
        menu.append_section(None, &s);
        let (a, path) = (Rc::downgrade(app), tr.path.clone());
        act(&group, "open-folder", move || {
            if let Some(app) = a.upgrade() {
                app.open_folder(&path);
            }
        });
        let (a, path) = (Rc::downgrade(app), tr.path.clone());
        act(&group, "copy-path", move || {
            if let Some(app) = a.upgrade() {
                app.window.clipboard().set_text(&path.to_string_lossy());
                app.toast("Path copied");
            }
        });
    }
    // Rows of a mood mix: "not this mood" takes them out of it (and out of that mood's radio
    // and later mixes).
    if let Some(mood) = rows.first().and_then(|(s, _)| s.context.strip_prefix("mix:mood:")).and_then(vinile_analysis::Mood::from_id)
        && !tracks.is_empty() {
            let ids: Vec<i64> = tracks.iter().map(|&t| store.tracks[t].id).collect();
            let s = gio::Menu::new();
            s.append(Some(&format!("Not {}", crate::mixes::mood_name(mood).to_lowercase())), Some("m.not-mood"));
            menu.append_section(None, &s);
            let a = Rc::downgrade(app);
            act(&group, "not-mood", move || {
                if let Some(app) = a.upgrade() {
                    for &id in &ids {
                        app.set_mood_exclusion(id, mood, true);
                    }
                    app.toast(&crate::widgets::plural(ids.len(), "track taken out of this mix", "tracks taken out of this mix"));
                    app.refresh();
                }
            });
        }
    // Rows of a playlist can be removed from it (missing entries too).
    if let Some(pid) = rows.first().and_then(|(s, _)| s.playlist) {
        let entries: Vec<(usize, String)> =
            rows.iter().filter_map(|(s, i)| s.row(*i).entry.map(|e| (e, s.row(*i).location.clone()))).collect();
        if !entries.is_empty() {
            let s = gio::Menu::new();
            s.append(Some("Remove from playlist"), Some("m.remove"));
            menu.append_section(None, &s);
            let a = Rc::downgrade(app);
            act(&group, "remove", move || {
                if let Some(app) = a.upgrade() {
                    app.remove_from_playlist(pid, &entries);
                }
            });
        }
    }
    popup(anchor, &menu, &group, at)
}

/// A mood chip in the Info panel: that mood's radio, or "not this mood" (and back).
pub fn mood_menu(app: &Rc<App>, track_id: i64, mood: vinile_analysis::Mood, anchor: &gtk::Widget) {
    let excluded = app.mood_exclusions.borrow().contains(&(track_id, mood));
    let group = gio::SimpleActionGroup::new();
    let menu = gio::Menu::new();
    let s = gio::Menu::new();
    s.append(Some(&format!("Start {} radio", mood.name())), Some("m.radio"));
    menu.append_section(None, &s);
    let s = gio::Menu::new();
    let name = mood.name().to_lowercase();
    s.append(Some(&if excluded { format!("It is {name} after all") } else { format!("Not {name}") }), Some("m.exclude"));
    menu.append_section(None, &s);
    let a = Rc::downgrade(app);
    act(&group, "radio", move || {
        if let Some(app) = a.upgrade() {
            app.start_radio(crate::radio::Seed::Mood(mood));
        }
    });
    let a = Rc::downgrade(app);
    act(&group, "exclude", move || {
        if let Some(app) = a.upgrade() {
            app.set_mood_exclusion(track_id, mood, !excluded);
            app.player().refresh_panel(crate::player::Panel::Info);
        }
    });
    popup(anchor, &menu, &group, None);
}

/// "Start radio", when analysis is on (or has results).
fn radio_item(app: &Rc<App>, menu: &gio::Menu, group: &gio::SimpleActionGroup, seed: crate::radio::Seed) {
    if !app.radio_available() && !app.settings.borrow().analysis {
        return;
    }
    let s = gio::Menu::new();
    s.append(Some("Start radio"), Some("m.radio"));
    menu.append_section(None, &s);
    let a = Rc::downgrade(app);
    act(group, "radio", move || {
        if let Some(app) = a.upgrade() {
            app.start_radio(seed.clone());
        }
    });
}

pub fn card_menu(app: &Rc<App>, kind: CardKind, i: usize, anchor: &gtk::Widget, at: Option<(f64, f64)>) {
    // A Continue playing card: the menu of what it continues, and a way to drop it.
    let continued = (kind == CardKind::Continue).then(|| app.continue_items.borrow().get(i).map(|c| c.context.clone())).flatten();
    let resume_at = continued.is_some().then_some(i);
    let (kind, i) = kind.underlying(app, i).unwrap_or((kind, i));
    let (ctx, tracks) = kind.tracks(app, i);
    let tracks = Rc::new(tracks);
    let group = gio::SimpleActionGroup::new();
    let menu = gio::Menu::new();
    let s = gio::Menu::new();
    // What the card's play button does, for the keyboard (the card itself opens the page).
    if let Some(ci) = resume_at {
        s.append(Some("Continue"), Some("m.resume"));
        let a = Rc::downgrade(app);
        act(&group, "resume", move || {
            if let Some(app) = a.upgrade() {
                app.resume(ci);
            }
        });
    }
    s.append(Some(if resume_at.is_some() { "Play from the start" } else { "Play" }), Some("m.play"));
    s.append(Some("Shuffle"), Some("m.shuffle"));
    menu.append_section(None, &s);
    for (name, shuffle) in [("play", false), ("shuffle", true)] {
        let (a, t, c) = (Rc::downgrade(app), tracks.clone(), ctx.clone());
        act(&group, name, move || {
            if let Some(app) = a.upgrade() {
                app.play(&c, &t, 0, shuffle);
            }
        });
    }
    queue_items(app, &menu, &group, &tracks);
    let store = app.store();
    let seed = match kind {
        CardKind::Album => Some(crate::radio::Seed::Album(store.albums[i].id)),
        CardKind::Artist => Some(crate::radio::Seed::Artist(store.artists[i].id)),
        CardKind::Genre => Some(crate::radio::Seed::Genre(store.genres[i].id)),
        CardKind::Playlist => Some(crate::radio::Seed::Playlist(store.playlists[i].id)),
        CardKind::Mix => app.current_mixes().mixes.get(i).map(|m| crate::mixes::radio_seed(&store, m)),
        CardKind::Continue => None,
    };
    if let Some(seed) = seed {
        radio_item(app, &menu, &group, seed);
    }
    if kind == CardKind::Album
        && let Some(aid) = store.albums[i].artist_id {
            let s = gio::Menu::new();
            item_i64(&s, "Go to artist", "m.go-artist", aid);
            menu.append_section(None, &s);
            let a = Rc::downgrade(app);
            act_i64(&group, "go-artist", move |id| {
                if let Some(app) = a.upgrade() {
                    app.go(Route::Artist(id));
                }
            });
        }
    if kind == CardKind::Artist {
        let aid = store.artists[i].id;
        let s = gio::Menu::new();
        s.append(Some("Change picture…"), Some("m.pic"));
        let custom = app.lib.reader().ok().is_some_and(|c| {
            c.query_row("SELECT source = 'user' FROM artist_images WHERE artist_id = ?1", [aid], |r| r.get::<_, bool>(0)).unwrap_or(false)
        });
        if custom {
            s.append(Some("Use a picture from the internet"), Some("m.pic-auto"));
        }
        menu.append_section(None, &s);
        let a = Rc::downgrade(app);
        act(&group, "pic", move || {
            if let Some(app) = a.upgrade() {
                app.choose_artist_picture(aid);
            }
        });
        let a = Rc::downgrade(app);
        act(&group, "pic-auto", move || {
            if let Some(app) = a.upgrade() {
                app.reset_artist_picture(aid);
            }
        });
    }
    if kind == CardKind::Playlist {
        playlist_items(app, &menu, &group, store.playlists[i].id);
    }
    if kind == CardKind::Mix
        && let Some(m) = app.current_mixes().mixes.get(i) {
            let s = gio::Menu::new();
            s.append(Some("Save as playlist…"), Some("m.save-mix"));
            menu.append_section(None, &s);
            let (a, id) = (Rc::downgrade(app), m.id.clone());
            act(&group, "save-mix", move || {
                if let Some(app) = a.upgrade() {
                    crate::dialogs::save_mix(&app, &id);
                }
            });
        }
    if let Some(c) = continued {
        let s = gio::Menu::new();
        s.append(Some("Remove from Continue playing"), Some("m.forget-resume"));
        menu.append_section(None, &s);
        let a = Rc::downgrade(app);
        act(&group, "forget-resume", move || {
            if let Some(app) = a.upgrade() {
                let _ = app.lib.forget_resume_point(&c);
                app.refresh();
            }
        });
    }
    popup(anchor, &menu, &group, at);
}

/// Rename / cover / delete for a playlist.
pub fn playlist_items(app: &Rc<App>, menu: &gio::Menu, group: &gio::SimpleActionGroup, pid: i64) {
    let s = gio::Menu::new();
    s.append(Some("Rename…"), Some("m.rename"));
    s.append(Some("Change cover…"), Some("m.cover"));
    let store = app.store();
    let has_custom = store.playlist_ix.get(&pid).is_some_and(|&i| store.playlists[i].cover.is_some());
    if has_custom {
        s.append(Some("Use the track covers"), Some("m.cover-reset"));
    }
    s.append(Some("Open containing folder"), Some("m.pl-folder"));
    menu.append_section(None, &s);
    let d = gio::Menu::new();
    d.append(Some("Delete playlist…"), Some("m.delete"));
    menu.append_section(None, &d);
    let a = Rc::downgrade(app);
    act(group, "rename", move || {
        if let Some(app) = a.upgrade() {
            crate::dialogs::rename_playlist(&app, pid);
        }
    });
    let a = Rc::downgrade(app);
    act(group, "cover", move || {
        if let Some(app) = a.upgrade() {
            crate::dialogs::change_cover(&app, pid);
        }
    });
    let a = Rc::downgrade(app);
    act(group, "cover-reset", move || {
        if let Some(app) = a.upgrade() {
            app.set_playlist_cover(pid, None);
        }
    });
    let a = Rc::downgrade(app);
    act(group, "pl-folder", move || {
        if let Some(app) = a.upgrade()
            && let Ok(p) = app.lib.playlist_path(pid) {
                app.open_folder(&p);
            }
    });
    let a = Rc::downgrade(app);
    act(group, "delete", move || {
        if let Some(app) = a.upgrade() {
            crate::dialogs::delete_playlist(&app, pid);
        }
    });
}

/// Menu for a playlist in the sidebar.
pub fn sidebar_playlist_menu(app: &Rc<App>, pid: i64, anchor: &gtk::Widget, at: Option<(f64, f64)>) {
    let store = app.store();
    let Some(&i) = store.playlist_ix.get(&pid) else { return };
    card_menu(app, CardKind::Playlist, i, anchor, at);
}
