//! Developer self-test (`--selftest`, with a scratch `--music` folder): drives the same App
//! methods the menus and drag-and-drop use, checks the .m3u8 on disk after each step, and opens
//! every kind of page.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;

use crate::app::App;
use crate::nav::Route;

fn file_lines(app: &App, pid: i64) -> Vec<String> {
    let p = app.lib.playlist_path(pid).expect("playlist path");
    std::fs::read_to_string(&p)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

fn entries(app: &App, pid: i64) -> Vec<String> {
    let s = app.store();
    let p = &s.playlists[s.playlist_ix[&pid]];
    p.entries.iter().map(|e| e.location.clone()).collect()
}

pub fn run(app: &Rc<App>) -> bool {
    let mut ok = true;
    let mut check = |what: &str, cond: bool, detail: String| {
        println!("{} {what}{}", if cond { "  ok  " } else { "  FAIL" }, if cond { String::new() } else { format!(": {detail}") });
        ok &= cond;
    };
    offline_checks(app, &mut check);
    // Only these, while working on them.
    match std::env::var("SELFTEST_ONLY").as_deref() {
        Ok("phone") => {
            phone_checks(app, &mut check);
            return ok;
        }
        Ok("phone-network") => {
            phone_network_checks(app, &mut check);
            return ok;
        }
        _ => {}
    }
    // The icons are built into the program, not read from the source folder.
    if let Some(display) = gtk::gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        let missing: Vec<&str> = ["io.github.ahmuro.Vinile", "io.github.ahmuro.Vinile-symbolic", "vinile-radio-symbolic", "vinile-heart-filled-symbolic"]
            .into_iter()
            .filter(|i| !theme.has_icon(i))
            .collect();
        check("icons: the app icon and the app's own icons are built in", missing.is_empty(), format!("missing {missing:?}"));
    }
    // The device volume is offered when PipeWire lets Vinile change it: always outside a
    // sandbox, and in a Flatpak once Vinile says it manages audio (`media.category`).
    {
        use gtk::prelude::*;
        wait_for(3000, || app.player().output_status().0.is_some_and(|o| o.sink.is_some()));
        let sink = app.player().output_status().0.and_then(|o| o.sink);
        let bar = &app.player().bar;
        let tip = bar.volume.tooltip_text().map(|t| t.to_string()).unwrap_or_default();
        check(
            "volume: the device's volume can be changed from the bar",
            sink.as_ref().is_some_and(|s| s.volume_control) && bar.volume.is_sensitive() && bar.mute.is_sensitive() && tip.starts_with("Device volume:") && !tip.contains("isn't allowed"),
            format!("sink {:?}, slider sensitive {}, tip {tip:?}", sink.map(|s| (s.description, s.volume_control)), bar.volume.is_sensitive()),
        );
    }
    // The first-run setup in front of this library: it covers the app (the player bar too),
    // Continue leads to its choices, and skipping it shows the app for good.
    {
        use gtk::prelude::*;
        app.settings.borrow_mut().welcome_pending = true;
        crate::welcome::attach(app, 2, None, false);
        let shown = || (app.stage.visible_child_name().map(|n| n.to_string()), app.bar.root.is_visible(), crate::welcome::active());
        let s = shown();
        check("welcome: covers the app and hides the player bar", s == (Some("welcome".into()), false, true), format!("{s:?}"));
        let page = app.stage.child_by_name("welcome");
        let next = page.as_ref().and_then(|p| crate::find_button(p, "Continue"));
        if let Some(b) = &next {
            b.emit_clicked();
        }
        let done = page.as_ref().and_then(|p| crate::find_button(p, "Done"));
        check("welcome: Continue leads to the choices", next.is_some() && done.is_some(), format!("continue {} done {}", next.is_some(), done.is_some()));
        crate::welcome::skip(app);
        let s = shown();
        let pending = app.settings.borrow().welcome_pending;
        check("welcome: skipping it shows the app and it doesn't come back", s == (Some("app".into()), true, false) && !pending, format!("{s:?}, still pending {pending}"));
    }
    let s = app.store();
    let n = s.tracks.len();
    check("library has tracks", n >= 5, format!("{n} tracks"));
    if n < 5 {
        return false;
    }
    let ids: Vec<i64> = s.tracks.iter().take(5).map(|t| t.id).collect();
    let rels: Vec<String> = s.tracks.iter().take(5).map(|t| t.rel.clone()).collect();
    drop(s);

    // Create with three tracks.
    let pid = app.lib.create_playlist("Selftest", &ids[..3]).expect("create");
    app.reload();
    let f = file_lines(app, pid);
    check("create: 3 entries on disk", f.len() == 3, format!("{f:?}"));
    check("create: store matches file", entries(app, pid) == f, format!("{:?}", entries(app, pid)));
    check("create: entries are the tracks' paths", f == rels[..3].to_vec(), format!("{f:?} vs {:?}", &rels[..3]));

    // One it has already and a new one: nothing is added before the answer.
    {
        use adw::prelude::*;
        let press = |button: &str| {
            // (The dialog's buttons hold their label as a widget of its own.)
            let text = |b: &gtk::Widget| b.is::<gtk::Button>() && crate::a11y::text_of(b) == button;
            let find = || app.window.visible_dialog().and_then(|d| on_screen(d.upcast_ref(), &text).into_iter().next());
            // (A dialog is on screen a moment before what it holds.)
            wait_for(2000, || find().is_some());
            let b = find();
            if let Some(b) = b.and_downcast_ref::<gtk::Button>() {
                b.emit_clicked();
            }
            let closed = wait_for(2000, || app.window.visible_dialog().is_none());
            b.is_some() && closed
        };
        let ask = |ids: &[i64]| {
            app.add_ids_to_playlist(pid, ids, None);
            wait_for(2000, || app.window.visible_dialog().is_some_and(|d| d.is_mapped()));
            let d = app.window.visible_dialog().and_downcast::<adw::AlertDialog>();
            d.and_then(|d| d.heading()).map(|h| h.to_string()).unwrap_or_default()
        };
        let before = file_lines(app, pid);
        let heading = ask(&[ids[0], ids[3]]);
        let waits = file_lines(app, pid) == before;
        let cancelled = press("Cancel") && file_lines(app, pid) == before;
        check("add: asks about a track the playlist has already", heading == "1 of 2 tracks is already in “Selftest”" && waits && cancelled, format!("{heading:?}, waits {waits}, cancelled {cancelled}"));
        ask(&[ids[0], ids[3]]);
        let pressed = press("Add the new one");
        let f = file_lines(app, pid);
        check("add: only the new one", pressed && f.len() == 4 && f[3] == rels[3], format!("pressed {pressed}, {f:?}"));
        let undone = app.undo_last();
        check("add: Undo takes it out again", undone && file_lines(app, pid) == before && entries(app, pid) == before, format!("{:?}", file_lines(app, pid)));
        let heading = ask(&[ids[0]]);
        let pressed = press("Add anyway");
        let f = file_lines(app, pid);
        check("add: the same track again, when told to", heading == "Already in “Selftest”" && pressed && f.len() == 4 && f[3] == rels[0], format!("{heading:?}, {f:?}"));
        app.undo_last();
        check("add: Undo takes out the new entry, not the first", file_lines(app, pid) == before, format!("{:?}", file_lines(app, pid)));
    }

    // Insert the 4th track at position 1 (drop between rows).
    app.add_ids_to_playlist(pid, &[ids[3]], Some(1));
    let f = file_lines(app, pid);
    check("insert at 1", f == vec![rels[0].clone(), rels[3].clone(), rels[1].clone(), rels[2].clone()], format!("{f:?}"));

    // Append (drop on the sidebar).
    app.add_ids_to_playlist(pid, &[ids[4]], None);
    let f = file_lines(app, pid);
    check("append", f.len() == 5 && f[4] == rels[4], format!("{f:?}"));

    // Move the first entry to the end (drag inside the playlist).
    app.move_in_playlist(pid, &[(0, rels[0].clone())], 5);
    let f = file_lines(app, pid);
    check("move first to end", f.first() == Some(&rels[3]) && f.last() == Some(&rels[0]), format!("{f:?}"));

    // Move two entries together to the top.
    let e = entries(app, pid);
    app.move_in_playlist(pid, &[(2, e[2].clone()), (3, e[3].clone())], 0);
    let f = file_lines(app, pid);
    check("move two to top", f[0] == e[2] && f[1] == e[3] && f.len() == 5, format!("{f:?}"));

    // Remove one (context menu).
    let e = entries(app, pid);
    let pl_path = app.lib.playlist_path(pid).unwrap();
    let bytes_before = std::fs::read(&pl_path).unwrap_or_default();
    app.remove_from_playlist(pid, &[(1, e[1].clone())]);
    let f = file_lines(app, pid);
    check("remove", f.len() == 4 && !f.contains(&e[1]), format!("{f:?}"));
    // Undo (the note's button): back in its place, every line of the file as it was.
    let undone = app.undo_last();
    let bytes_after = std::fs::read(&pl_path).unwrap_or_default();
    check("remove: Undo puts the file back as it was", undone && bytes_after == bytes_before, format!("{:?}", file_lines(app, pid)));
    check("remove: Undo shows in the store", entries(app, pid) == e, format!("{:?}", entries(app, pid)));
    check("remove: Undo only once", !app.undo_last(), String::new());
    app.remove_from_playlist(pid, &[(1, e[1].clone())]);

    // A stale position (the file changed meanwhile) must not remove the wrong entry.
    let e = entries(app, pid);
    app.remove_from_playlist(pid, &[(0, "not/in/the/playlist.flac".into())]);
    let f = file_lines(app, pid);
    check("stale remove is refused", f == e, format!("{f:?}"));

    // Rename keeps the id and moves the file.
    let old = app.lib.playlist_path(pid).unwrap();
    app.lib.rename_playlist(pid, "Selftest renamed").expect("rename");
    app.reload();
    let new = app.lib.playlist_path(pid).unwrap();
    check("rename: old file gone", !old.exists(), old.display().to_string());
    check("rename: new file", new.exists() && new.file_name().unwrap() == "Selftest renamed.m3u8", new.display().to_string());
    check("rename: same entries", file_lines(app, pid) == f, String::new());
    let s = app.store();
    check("rename: store title", s.playlists[s.playlist_ix[&pid]].title == "Selftest renamed", String::new());
    drop(s);

    // Likes.
    let t = 0usize;
    app.set_like(&[t], true);
    let liked = app.lib.reader().ok().and_then(|c| vinile_library::Library::likes(&c).ok()).unwrap_or_default();
    check("like saved", liked.contains(&ids[0]) && app.store().liked(t), String::new());
    let like_time = || app.lib.reader().ok().and_then(|c| vinile_library::Library::liked_times(&c, &[ids[0]]).ok()).unwrap_or_default();
    let first = like_time();
    app.set_like(&[t], false);
    let liked = app.lib.reader().ok().and_then(|c| vinile_library::Library::likes(&c).ok()).unwrap_or_default();
    check("unlike saved", !liked.contains(&ids[0]), String::new());
    // Undo gives the like back with its first time (its place in Liked).
    let undone = app.undo_last();
    check("unlike: Undo likes again, as first liked", undone && !first.is_empty() && like_time() == first && app.store().liked(t), format!("{first:?} {:?}", like_time()));
    app.set_like(&[t], false);

    // Likes kept as a playlist: both directions, and edits made by another program.
    let pump = |ms: u64| {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            while glib::MainContext::default().iteration(false) {}
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let liked_ids = || app.lib.reader().ok().and_then(|c| vinile_library::Library::likes(&c).ok()).unwrap_or_default();
    app.set_like(&[0], true);
    app.set_liked_playlist(true);
    pump(50);
    let lp = app.liked_playlist();
    check("liked: playlist created", lp.is_some(), String::new());
    let Some(lp) = lp else { return false };
    check("liked: holds the earlier like", file_lines(app, lp) == vec![rels[0].clone()], format!("{:?}", file_lines(app, lp)));
    app.set_like(&[1], true);
    pump(50);
    check("liked: a like is appended", file_lines(app, lp) == vec![rels[0].clone(), rels[1].clone()], format!("{:?}", file_lines(app, lp)));
    app.set_like(&[0], false);
    pump(50);
    check("liked: an unlike is removed", file_lines(app, lp) == vec![rels[1].clone()], format!("{:?}", file_lines(app, lp)));
    app.undo_last();
    pump(50);
    check("liked: Undo puts the entry back in its place", file_lines(app, lp) == vec![rels[0].clone(), rels[1].clone()] && app.store().liked(0), format!("{:?}", file_lines(app, lp)));
    app.set_like(&[0], false);
    pump(50);
    app.add_ids_to_playlist(lp, &[ids[2]], None);
    check("liked: adding to the playlist likes", liked_ids().contains(&ids[2]) && app.store().liked(2), String::new());
    let e = entries(app, lp);
    app.remove_from_playlist(lp, &[(0, e[0].clone())]);
    check("liked: removing from the playlist unlikes", !liked_ids().contains(&ids[1]) && !app.store().liked(1), format!("{:?}", liked_ids()));
    app.undo_last();
    pump(50);
    check("liked: Undo puts it back and likes it again", file_lines(app, lp).first() == Some(&e[0]) && liked_ids().contains(&ids[1]) && app.store().liked(1), format!("{:?}", file_lines(app, lp)));
    let e = entries(app, lp);
    app.remove_from_playlist(lp, &[(0, e[0].clone())]);
    // Another program takes track 2 out and puts track 3 in.
    let path = app.lib.playlist_path(lp).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let edited = text.replace(&rels[2], &rels[3]);
    std::fs::write(&path, edited).unwrap();
    pump(3000);
    let l = liked_ids();
    check("liked: an outside edit changes likes", l.contains(&ids[3]) && !l.contains(&ids[2]), format!("{l:?}"));
    check("liked: the store follows", app.store().liked(3) && !app.store().liked(2), String::new());
    // Deleted outside: the option turns off and likes stay.
    std::fs::remove_file(&path).unwrap();
    pump(3000);
    check("liked: option off when the playlist is gone", app.settings.borrow().liked_playlist.is_none(), String::new());
    check("liked: likes kept", liked_ids().contains(&ids[3]), String::new());
    app.set_like(&[3], false);

    // Sidebar order: by name, a drag switches to the custom order, renaming keeps the place.
    let titles = |app: &App| -> Vec<String> {
        let s = app.store();
        app.playlist_order().into_iter().map(|i| s.playlists[i].title.clone()).filter(|t| t.starts_with("Order ")).collect()
    };
    let mut made = Vec::new();
    for t in ["Order B", "Order A", "Order C"] {
        made.push(app.lib.create_playlist(t, &ids[..1]).expect("create"));
    }
    app.reload();
    check("order: by name", titles(app) == ["Order A", "Order B", "Order C"], format!("{:?}", titles(app)));
    app.move_playlist(made[2], made[1], false);
    check("order: drag C before A", titles(app) == ["Order C", "Order A", "Order B"], format!("{:?}", titles(app)));
    check("order: dragging switches to custom", !app.settings.borrow().playlists_by_name, String::new());
    app.move_playlist(made[1], made[0], true);
    check("order: drag A after B", titles(app) == ["Order C", "Order B", "Order A"], format!("{:?}", titles(app)));
    app.set_playlists_by_name(true);
    check("order: back to by name", titles(app) == ["Order A", "Order B", "Order C"], format!("{:?}", titles(app)));
    app.set_playlists_by_name(false);
    check("order: custom order kept", titles(app) == ["Order C", "Order B", "Order A"], format!("{:?}", titles(app)));
    app.rename_playlist(made[1], "Order Z").expect("rename");
    check("order: a rename keeps the place", titles(app) == ["Order C", "Order B", "Order Z"], format!("{:?}", titles(app)));
    for id in &made {
        if let Ok(p) = app.lib.playlist_path(*id) {
            let _ = std::fs::remove_file(&p);
            let _ = app.lib.apply_paths(std::slice::from_ref(&p));
        }
    }
    app.set_playlists_by_name(true);
    app.reload();

    // Every kind of page builds.
    let s = app.store();
    // Radio (needs analysis results in the data folder; skipped without them).
    pump(300);
    if !app.radio_available() {
        println!("  --   radio: skipped (no analysis results in this data folder)");
    } else {
        radio_checks(app, &mut check, &pump);
    }

    mix_checks(app, pid, &mut check, &pump);
    // A card is never saved in the music folder (this one is a scratch copy).
    {
        let card: gtk::gdk::Texture = crate::art::texture(&image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255])));
        let file = app.lib.root().join("zz card.png");
        let got = Rc::new(std::cell::RefCell::new(None));
        let g = got.clone();
        crate::recap::save_to(app, &card, file.clone(), move |r| *g.borrow_mut() = Some(r.is_err()));
        pump(300);
        check("cards: the music folder is refused", *got.borrow() == Some(true) && !file.exists(), format!("{:?}, there: {}", got.borrow(), file.exists()));
    }
    replace_checks(app, &mut check);

    let mut routes = vec![
        Route::Home,
        Route::Search,
        Route::Recents,
        Route::Insights,
        Route::Settings,
        Route::Tracks,
        Route::Albums,
        Route::Artists,
        Route::Genres,
        Route::Playlist(pid),
    ];
    routes.extend(s.albums.iter().take(3).map(|a| Route::Album(a.id)));
    routes.extend(s.artists.iter().take(3).map(|a| Route::Artist(a.id)));
    routes.extend(s.genres.iter().take(3).map(|g| Route::Genre(g.id)));
    drop(s);
    for r in &routes {
        app.go(r.clone());
        check(&format!("page {r:?}"), app.route() == *r, format!("now at {:?}", app.route()));
    }
    crate::pages::set_search("a");
    app.go(Route::Home);
    app.go(Route::Search);
    for _ in 0..3 {
        app.back();
    }
    app.forward();
    check("back/forward", true, String::new());

    keyboard_checks(app, pid, &mut check);

    // Delete: to the trash, page falls back to Home.
    app.go(Route::Playlist(pid));
    let path = app.lib.playlist_path(pid).unwrap();
    // (Removed directly: the test must not leave files in the user's trash.)
    let removed = std::fs::remove_file(&path).is_ok();
    let _ = app.lib.apply_paths(std::slice::from_ref(&path));
    app.reload();
    check("delete: file removed", removed && !path.exists(), path.display().to_string());
    check("delete: gone from the store", !app.store().playlist_ix.contains_key(&pid), String::new());
    check("delete: page fell back to Home", app.route() == Route::Home, format!("{:?}", app.route()));
    phone_checks(app, &mut check);
    ok
}

fn named(w: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    use gtk::prelude::*;
    if w.widget_name() == name {
        return Some(w.clone());
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        if let Some(x) = named(&ch, name) {
            return Some(x);
        }
        c = ch.next_sibling();
    }
    None
}

/// The keyboard: Tab reaches every album card, rows below the view too (GTK alone skips
/// them), every track row is one stop, and Alt+↓ in a playlist moves the row in the file and
/// keeps the focus on it.
/// Check runs are offline, whatever the profile says (`Settings::hold_offline`,
/// `http::go_offline`): a test profile shares the keyring, so it would send with your accounts.
fn offline_checks(app: &App, check: &mut dyn FnMut(&str, bool, String)) {
    let s = app.settings.borrow();
    let file = crate::settings::Settings::load(&app.settings_path);
    let saved = [file.online_images, file.online_lyrics, file.scrobble, file.now_playing];
    let now = [s.online_images, s.online_lyrics, s.scrobble, s.now_playing];
    check(
        "offline: no online pictures, lyrics, scrobbles or Now playing; the settings file keeps its own",
        now == [false; 4] && s.held_online.is_some_and(|h| h == saved),
        format!("now {now:?}, held {:?}, file {saved:?}", s.held_online),
    );
    let refused = vinile_online::Http::new().get_bytes("http://127.0.0.1:9/").err().map(|e| e.to_string());
    check("offline: every request is refused", refused.as_deref().is_some_and(|e| e.ends_with("no network in check runs")), format!("{refused:?}"));
}

fn keyboard_checks(app: &Rc<App>, pid: i64, check: &mut dyn FnMut(&str, bool, String)) {
    use gtk::prelude::*;
    let focus = || gtk::prelude::GtkWindowExt::focus(&app.window);
    app.go(Route::Albums);
    pump(300);
    let n = app.page_list().map_or(0, |pl| pl.card_count());
    let mut seen = std::collections::HashSet::new();
    for _ in 0..n + 60 {
        crate::a11y::press_tab(app, true);
        pump(40);
        if let Some(f) = focus().filter(|f| f.has_css_class("sn-card")) {
            seen.insert(crate::a11y::text_of(&f));
        }
    }
    check("keyboard: Tab reaches every album card", n > 6 && seen.len() == n, format!("{} of {n}", seen.len()));

    app.go(Route::Tracks);
    pump(300);
    let n = app.store().tracks.len();
    let mut rows = std::collections::HashSet::new();
    let mut other_stops_in_rows = 0;
    for _ in 0..n + 60 {
        crate::a11y::press_tab(app, true);
        pump(30);
        let Some(pl) = app.page_list() else { break };
        if pl.focused_row().is_some() {
            if focus().is_some_and(|f| f.type_().name() == "GtkListItemWidget") {
                rows.extend(pl.focus_pos());
            } else {
                other_stops_in_rows += 1;
            }
        }
    }
    check("keyboard: every track row is one Tab stop", rows.len() == n && other_stops_in_rows == 0, format!("{} rows of {n}, {other_stops_in_rows} stops inside rows", rows.len()));

    // Down a long list and back up with the arrows: no row ends up under the sticky header,
    // and the climb ends with the page's top shown. Then Home, from further down.
    app.go(Route::Tracks);
    pump(300);
    let key = |k: gtk::gdk::Key, ms: u64| {
        crate::a11y::press_key(app, k);
        pump(ms);
    };
    for _ in 0..40 {
        if app.page_list().is_some_and(|pl| pl.focused_row().is_some()) {
            break;
        }
        key(gtk::gdk::Key::Tab, 30);
    }
    let value = || app.page_list().map_or(-1.0, |pl| pl.scroller.vadjustment().value());
    let mut deepest: f64 = 0.0;
    for _ in 0..n {
        key(gtk::gdk::Key::Down, 30);
        deepest = deepest.max(value());
    }
    pump(300);
    let mut covered = Vec::new();
    for i in 0..n + 2 {
        key(gtk::gdk::Key::Up, 80);
        if app.page_list().is_some_and(|pl| pl.focus_covered()) {
            covered.push(i);
        }
    }
    pump(500);
    let first = app.page_list().and_then(|pl| pl.focus_pos());
    check(
        "keyboard: going up a long list, no row is left under the sticky header, and the top comes back",
        deepest > 220.0 && covered.is_empty() && value() == 0.0,
        format!("down to {deepest:.0} (the header shows past 220), covered after presses {covered:?}, ends at {:.0}", value()),
    );
    for _ in 0..12 {
        key(gtk::gdk::Key::Down, 30);
    }
    pump(300);
    let before = value();
    key(gtk::gdk::Key::Home, 300);
    check(
        "keyboard: Home goes to the first row, at the page's top",
        before > 0.0 && value() == 0.0 && app.page_list().and_then(|pl| pl.focus_pos()) == first && first.is_some(),
        format!("from {before:.0} to {:.0}, focus on {:?}, first row {first:?}", value(), app.page_list().and_then(|pl| pl.focus_pos())),
    );

    // Arrow keys on cards, which GTK's own can't reach: Right along a row and on into the
    // next, Left back, Up and Down in the same column, End to the last card, Home back.
    app.go(Route::Albums);
    pump(300);
    // (position in the list, x in the list, title) of the focused card.
    let card = || -> Option<(u32, i32, String)> {
        let f = focus().filter(|f| f.has_css_class("sn-card"))?;
        let pl = app.page_list()?;
        Some((pl.focus_pos()?, f.compute_bounds(&pl.list)?.x().round() as i32, crate::a11y::text_of(&f)))
    };
    for _ in 0..40 {
        if card().is_some() {
            break;
        }
        key(gtk::gdk::Key::Tab, 30);
    }
    let first = card();
    let mut along = 0;
    while along < 30 && card().map(|c| c.0) == first.as_ref().map(|c| c.0) {
        key(gtk::gdk::Key::Right, 40);
        along += 1;
    }
    let next_row = card();
    key(gtk::gdk::Key::Left, 40);
    let back = card();
    key(gtk::gdk::Key::Right, 40);
    key(gtk::gdk::Key::Right, 40);
    let second = card();
    key(gtk::gdk::Key::Up, 100);
    let up = card();
    key(gtk::gdk::Key::Down, 100);
    let down = card();
    key(gtk::gdk::Key::End, 300);
    let end = card();
    let last = app.page_list().map(|pl| pl.model.n_items().saturating_sub(1));
    key(gtk::gdk::Key::Home, 300);
    let home = card();
    let (p, x) = first.as_ref().map_or((0, 0), |c| (c.0, c.1));
    let at = |c: &Option<(u32, i32, String)>, pos: u32, col: Option<i32>| c.as_ref().is_some_and(|c| c.0 == pos && col.is_none_or(|x| (c.1 - x).abs() <= 1));
    let x2 = second.as_ref().map_or(-1, |c| c.1);
    check(
        "keyboard: arrows on cards go along a row and on, up and down a column, End and Home",
        first.is_some()
            && along >= 2
            && at(&next_row, p + 1, Some(x))
            && back.as_ref().is_some_and(|c| c.0 == p && c.1 > x)
            && at(&second, p + 1, None)
            && x2 > x
            && at(&up, p, Some(x2))
            && at(&down, p + 1, Some(x2))
            && end.as_ref().map(|c| c.0) == last
            && at(&home, p, Some(x))
            && value() == 0.0,
        format!("first {first:?}, {along} Right to {next_row:?}, Left {back:?}, Right Right {second:?}, Up {up:?}, Down {down:?}, End {end:?} (last item {last:?}), Home {home:?} at {:.0}", value()),
    );

    app.go(Route::Playlist(pid));
    pump(300);
    let before = file_lines(app, pid);
    if let Some(pl) = app.page_list() {
        pl.focus_entries(&[0]);
    }
    pump(100);
    let row = app.page_list().and_then(|pl| pl.focused_row());
    let moved = row.is_some_and(|r| r.move_by(app, 1));
    pump(200);
    let after = file_lines(app, pid);
    let mut want = before.clone();
    if want.len() > 1 {
        want.swap(0, 1);
    }
    let focused = app.page_list().and_then(|pl| pl.focused_row()).and_then(|r| r.entry());
    let at = focus().map(|f| f.type_().name().to_string());
    check(
        "keyboard: Alt+Down moves a playlist row and keeps the focus on it",
        moved && before.len() > 1 && after == want && focused == Some(1),
        format!("{before:?} → {after:?}, focus on entry {focused:?} ({at:?}), moved {moved}"),
    );
}

/// Pump the main loop until `cond` holds (or `ms` pass); whether it did.
fn wait_for(ms: u64, cond: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        pump(50);
    }
    cond()
}

/// A file replaced by a new version, through the folder watcher: a strong match is done on its
/// own (history, like, playlist spot and queue kept), Undo, picking the file by hand, and a
/// weaker match confirmed from Insights. Only files the test makes itself (cut, retagged
/// copies of a sample, and FLACs made from them with ffmpeg) are added to and removed from
/// the scratch music folder.
fn replace_checks(app: &Rc<App>, check: &mut dyn FnMut(&str, bool, String)) {
    use gtk::prelude::*;
    use vinile_library::Library;
    use vinile_library::replace::How;
    use vinile_playback::engine::Command;
    use vinile_playback::queue::QueueItem;

    let src = app.store().tracks.iter().find(|t| t.codec == "MP3").map(|t| t.path.clone());
    let Some(src) = src else {
        println!("  --   replacements: skipped (no MP3 in this library)");
        return;
    };
    let tmp = app.lib.paths().data.join("selftest-replace");
    let _ = std::fs::create_dir_all(&tmp);
    let ffmpeg = |input: &std::path::Path, out: &str, args: &[&str]| -> bool {
        std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(input)
            .args(args)
            .arg(tmp.join(out))
            .status()
            .is_ok_and(|s| s.success())
    };
    let tags = |title: &str, album: &str, track: &str| -> Vec<String> {
        ["title", title, "artist", "Selftest Artist", "album", album, "track", track]
            .chunks(2)
            .flat_map(|kv| ["-metadata".to_string(), format!("{}={}", kv[0], kv[1])])
            .collect()
    };
    let make = |input: &std::path::Path, out: &str, cut: &str, codec: &[&str], t: Vec<String>| -> bool {
        let mut args: Vec<&str> = vec!["-map", "0:a", "-map_metadata", "-1", "-t", cut];
        args.extend_from_slice(codec);
        args.extend(t.iter().map(String::as_str));
        ffmpeg(input, out, &args)
    };
    let flac = ["-c:a", "flac", "-sample_fmt", "s16"];
    let made = make(&src, "a.mp3", "30", &["-c:a", "copy"], tags("Selftest Song", "Selftest Album", "1"))
        && make(&tmp.join("a.mp3"), "a.flac", "30", &flac, tags("Selftest Song", "Selftest Album", "1"))
        && make(&src, "b.mp3", "25", &["-c:a", "copy"], tags("Selftest Tune", "Selftest Album", "2"))
        && make(&tmp.join("b.mp3"), "b.flac", "25", &flac, tags("Selftest Tune (Remastered)", "Selftest Album (Deluxe)", "2"));
    if !made {
        println!("  --   replacements: skipped (ffmpeg not available)");
        let _ = std::fs::remove_dir_all(&tmp);
        return;
    }
    let root = app.lib.root().to_path_buf();
    let id_of = |rel: &str| app.store().tracks.iter().find(|t| t.rel == rel).map(|t| t.id);
    let codec_of = |id: i64| {
        let s = app.store();
        s.track_ix.get(&id).map(|&t| s.tracks[t].codec.clone())
    };
    let plays = |id: i64| app.lib.reader().ok().and_then(|c| app.lib.track_stats(&c, id).ok()).map(|s| s.plays).unwrap_or(-1);
    let recent = || app.lib.reader().ok().and_then(|c| Library::recent_replacements(&c, 10).ok()).unwrap_or_default();
    let play = |id: i64, at: i64| {
        let e = vinile_library::plays::PlayEvent {
            track_id: id,
            started_at_ms: at,
            ms_played: 30_000,
            duration_ms: Some(30_000),
            context: None,
            end: vinile_library::plays::End::Finished,
        };
        let _ = app.lib.record_play(&e);
    };

    // Two songs arrive.
    let _ = std::fs::copy(tmp.join("a.mp3"), root.join("zz Selftest Song.mp3"));
    let _ = std::fs::copy(tmp.join("b.mp3"), root.join("zz Selftest Tune.mp3"));
    let arrived = wait_for(8000, || id_of("zz Selftest Song.mp3").is_some() && id_of("zz Selftest Tune.mp3").is_some());
    check("replace: test songs picked up by the watcher", arrived, String::new());
    if !arrived {
        let _ = std::fs::remove_file(root.join("zz Selftest Song.mp3"));
        let _ = std::fs::remove_file(root.join("zz Selftest Tune.mp3"));
        let _ = std::fs::remove_dir_all(&tmp);
        return;
    }
    let (a, b) = (id_of("zz Selftest Song.mp3").unwrap(), id_of("zz Selftest Tune.mp3").unwrap());
    play(a, 1_000);
    play(a, 2_000);
    play(b, 3_000);
    let _ = app.lib.set_like(a, true);
    let pid = app.lib.create_playlist("Replace test", &[a, b]).expect("create");
    app.reload();
    if let Some(p) = app.player.get() {
        p.send(Command::AddToQueue(vec![QueueItem { track_id: a, path: root.join("zz Selftest Song.mp3") }]));
    }

    // The MP3 is replaced by a FLAC of the same song: done on its own.
    let _ = std::fs::remove_file(root.join("zz Selftest Song.mp3"));
    let _ = std::fs::copy(tmp.join("a.flac"), root.join("zz Selftest Song.flac"));
    let done = wait_for(8000, || codec_of(a).as_deref() == Some("FLAC"));
    check("replace: strong match keeps the track", done, format!("codec {:?}, new id {:?}", codec_of(a), id_of("zz Selftest Song.flac")));
    check("replace: plays kept", plays(a) == 2, format!("{} plays", plays(a)));
    let liked = app.lib.reader().ok().and_then(|c| Library::likes(&c).ok()).is_some_and(|l| l.contains(&a));
    check("replace: like kept", liked, String::new());
    let f = file_lines(app, pid);
    check("replace: playlist names the new file", f.first().map(String::as_str) == Some("zz Selftest Song.flac"), format!("{f:?}"));
    let r = recent();
    check("replace: logged as automatic", r.first().is_some_and(|x| x.track_id == a && x.how == How::Auto), format!("{r:?}"));
    let in_queue = app.player.get().is_some_and(|p| p.player.queue().up_next().any(|i| i.track_id == a && i.path == root.join("zz Selftest Song.flac")));
    check("replace: queue plays the new file", in_queue, String::new());
    pump(1800); // the note

    // Undo: the FLAC is a track of its own again; the history stays with the old file.
    if let Some(rep) = r.first().cloned() {
        crate::replacements::undo(app, vec![rep]);
    }
    let undone = wait_for(5000, || id_of("zz Selftest Song.flac").is_some_and(|n| n != a));
    let n = id_of("zz Selftest Song.flac").unwrap_or(0);
    check("replace: undo", undone && !app.store().track_ix.contains_key(&a), format!("flac id {n}"));
    check("replace: undo keeps the history with the old track", plays(a) == 2 && plays(n) == 0, format!("{} / {}", plays(a), plays(n)));
    let f = file_lines(app, pid);
    check("replace: undo names the old file again", f.first().map(String::as_str) == Some("zz Selftest Song.mp3"), format!("{f:?}"));

    // Picked by hand, as you would: Insights → Files that went missing → Replaced by…, the
    // page scrolled so the button is mid-screen, pressed (it takes the focus), the file picked.
    crate::pages::insights::open(app, "vanished");
    let bname = format!("replaced-by-{a}");
    wait_for(3000, || named(app.window.upcast_ref(), &bname).is_some());
    let btn = named(app.window.upcast_ref(), &bname).and_then(|w| w.downcast::<gtk::Button>().ok());
    check("replace: Files that went missing offers Replaced by…", btn.is_some(), String::new());
    if let Some(b) = &btn
        && let Some(sw) = b.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>()
        && let Some(r) = b.compute_bounds(&sw)
    {
        let adj = sw.vadjustment();
        adj.set_value(adj.value() + f64::from(r.y()) - f64::from(sw.height()) / 2.0);
    }
    pump(500);
    let before = app.scroll_here();
    if let Some(b) = &btn {
        b.grab_focus();
        b.emit_clicked();
    }
    {
        {
            wait_for(2000, || named(app.window.upcast_ref(), &format!("pick-{n}")).is_some());
            let row = named(app.window.upcast_ref(), &format!("pick-{n}"));
            check("replace: the picker offers the FLAC", row.is_some(), String::new());
            if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
                pump(500);
                let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join("replace-picker.png"), true);
            }
            if let Some(row) = row.and_then(|r| r.downcast::<adw::ActionRow>().ok()) {
                adw::prelude::ActionRowExt::activate(&row);
            }
            let done = wait_for(5000, || codec_of(a).as_deref() == Some("FLAC"));
            check("replace: picked by hand", done && plays(a) == 2, format!("{:?}", codec_of(a)));
            check("replace: logged as picked", recent().first().is_some_and(|x| x.how == How::Manual), String::new());
            pump(1800);
            let after = app.scroll_here();
            // One row fewer: where it was, or at the end if the tab got shorter than that.
            check("replace: Insights stays where it was after picking", before > 100.0 && (after - before.min(app.scroll_max())).abs() < 2.0, format!("scrolled {before:.0} → {after:.0} of {:.0}", app.scroll_max()));
        }
    }

    // A weaker match (remastered, another album): suggested, not done; confirmed in Insights.
    let _ = std::fs::remove_file(root.join("zz Selftest Tune.mp3"));
    let _ = std::fs::copy(tmp.join("b.flac"), root.join("zz Selftest Tune (Remastered).flac"));
    let arrived = wait_for(8000, || id_of("zz Selftest Tune (Remastered).flac").is_some());
    let e = id_of("zz Selftest Tune (Remastered).flac").unwrap_or(0);
    check("replace: weaker match is not done on its own", arrived && e != b && !app.store().track_ix.contains_key(&b), format!("{e}"));
    let sg = app.lib.reader().ok().and_then(|c| Library::replacement_suggestions(&c).ok()).unwrap_or_default();
    check("replace: weaker match is suggested", sg.iter().any(|x| x.missing == b && x.candidates == vec![e]), format!("{sg:?}"));
    crate::replacements::review(app);
    let name = format!("same-{b}-{e}");
    wait_for(5000, || named(app.window.upcast_ref(), &name).is_some());
    let btn = named(app.window.upcast_ref(), &name);
    check("replace: Insights shows it with Same song", btn.is_some(), String::new());
    // On its tab, with the count on the tab's name (both rows: the page's and the bar's).
    let labels: Vec<String> = {
        fn walk(w: &gtk::Widget, out: &mut Vec<String>) {
            if let Some(b) = w.downcast_ref::<gtk::ToggleButton>()
                && let Some(l) = b.label().filter(|l| l.starts_with("Replaced files"))
            {
                out.push(format!("{l}{}", if b.is_active() { " (open)" } else { "" }));
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                walk(&ch, out);
                c = ch.next_sibling();
            }
        }
        let mut v = Vec::new();
        if let Some(r) = app.page_root() {
            walk(&r, &mut v);
        }
        v
    };
    check("replace: Review opens Replaced files, its tab saying how many wait", labels.len() == 2 && labels.iter().all(|l| l == "Replaced files · 1 (open)"), format!("{labels:?}"));
    if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
        pump(600);
        let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join("replace-insights.png"), false);
    }
    // Scrolled down a little (the buttons still in view): answering keeps the page where it is.
    // (A short window, so the tab scrolls at all with only this one waiting.)
    let (w0, h0) = (app.window.width(), app.window.height());
    let (dw, dh) = app.window.default_size();
    app.window.set_default_size(w0, 520);
    wait_for(3000, || app.window.height() < h0);
    pump(400);
    app.scroll_to(120.0);
    pump(400);
    let before = app.scroll_here();
    if let Some(btn) = btn.and_then(|w| w.downcast::<gtk::Button>().ok()) {
        btn.emit_clicked();
    }
    let done = wait_for(5000, || codec_of(b).as_deref() == Some("FLAC"));
    check("replace: confirmed from Insights", done && plays(b) == 1, format!("{:?}", codec_of(b)));
    pump(1500);
    let after = app.scroll_here();
    // The answered one leaves the tab: where it was, or at the end if it got shorter than that.
    check("replace: Insights stays where it was", before > 0.0 && (after - before.min(app.scroll_max())).abs() < 2.0, format!("scrolled {before:.0} → {after:.0} of {:.0}", app.scroll_max()));
    app.window.set_default_size(dw, dh);
    wait_for(3000, || app.window.height() == h0);
    check("replace: logged as confirmed", recent().first().is_some_and(|x| x.track_id == b && x.how == How::Confirmed), String::new());
    if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
        pump(800);
        let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join("replace-done.png"), false);
    }

    // Probable duplicates: a second copy turns up; you checked it and dismiss the group.
    let _ = std::fs::copy(tmp.join("a.flac"), root.join("zz Selftest Song (copy).flac"));
    let arrived = wait_for(8000, || id_of("zz Selftest Song (copy).flac").is_some());
    let c = id_of("zz Selftest Song (copy).flac").unwrap_or(0);
    let dups = || {
        app.lib
            .reader()
            .ok()
            .and_then(|c| vinile_library::insights::compute(&c).ok())
            .map(|i| (i.hygiene.duplicates, i.hygiene.duplicates_dismissed))
            .unwrap_or_default()
    };
    let listed = |d: &[Vec<i64>]| d.iter().find(|g| g.contains(&a) && g.contains(&c)).cloned();
    let group = listed(&dups().0);
    check("duplicates: a second copy is listed", arrived && group.is_some(), format!("{c} {:?}", dups()));
    let first = group.as_ref().map(|g| g[0]).unwrap_or(0);
    let dname = format!("dup-dismiss-{first}");
    crate::pages::insights::forget();
    crate::pages::insights::open(app, "duplicates");
    app.refresh();
    wait_for(3000, || named(app.window.upcast_ref(), &dname).is_some());
    pump(1200); // the rebuilt page takes over
    let btn = named(app.window.upcast_ref(), &dname).and_then(|w| w.downcast::<gtk::Button>().ok());
    check("duplicates: the group has Dismiss", btn.is_some(), String::new());
    if let Some(b) = &btn
        && let Some(sw) = b.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>()
        && let Some(r) = b.compute_bounds(&sw)
    {
        let adj = sw.vadjustment();
        adj.set_value(adj.value() + f64::from(r.y()) - f64::from(sw.height()) / 2.0);
    }
    pump(500);
    let before = app.scroll_here();
    if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
        pump(800);
        let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join("duplicates.png"), false);
    }
    if let Some(b) = &btn {
        b.grab_focus();
        b.emit_clicked();
    }
    pump(1500);
    let (d, hidden) = dups();
    check("duplicates: Dismiss hides the group", listed(&d).is_none() && hidden >= 1 && named(app.window.upcast_ref(), &dname).is_none(), format!("{hidden}"));
    let after = app.scroll_here();
    check("duplicates: Insights stays where it was", before > 100.0 && (after - before.min(app.scroll_max())).abs() < 2.0, format!("scrolled {before:.0} → {after:.0}"));
    let undone = app.undo_last();
    pump(1500);
    check("duplicates: Undo lists it again", undone && listed(&dups().0).is_some() && named(app.window.upcast_ref(), &dname).is_some(), String::new());
    let _ = app.lib.dismiss_duplicates(group.as_deref().unwrap_or_default());
    crate::pages::insights::forget();
    app.refresh();
    pump(1000);
    let again = named(app.window.upcast_ref(), "dup-show-again").and_then(|w| w.downcast::<gtk::Button>().ok());
    check("duplicates: dismissed ones are counted, with Show Again", again.is_some(), String::new());
    if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
        pump(800);
        let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join("duplicates-dismissed.png"), false);
    }
    if let Some(b) = again {
        b.emit_clicked();
    }
    pump(1000);
    let (d, hidden) = dups();
    check("duplicates: Show Again lists them again", listed(&d).is_some() && hidden == 0, format!("{hidden}"));
    // A third copy: the group shows again even when its first two were dismissed.
    let _ = app.lib.dismiss_duplicates(group.as_deref().unwrap_or_default());
    let _ = std::fs::copy(tmp.join("a.flac"), root.join("zz Selftest Song (copy 2).flac"));
    let arrived = wait_for(8000, || id_of("zz Selftest Song (copy 2).flac").is_some());
    let c2 = id_of("zz Selftest Song (copy 2).flac").unwrap_or(0);
    let d = dups().0;
    check("duplicates: another copy brings the group back", arrived && d.iter().any(|g| g.contains(&a) && g.contains(&c) && g.contains(&c2)), format!("{d:?}"));

    // Clean up what the test added.
    let gone: Vec<std::path::PathBuf> =
        ["zz Selftest Song.flac", "zz Selftest Tune (Remastered).flac", "zz Selftest Song (copy).flac", "zz Selftest Song (copy 2).flac"]
            .iter()
            .map(|n| root.join(n))
            .collect();
    for p in &gone {
        let _ = std::fs::remove_file(p);
    }
    let pl = app.lib.playlist_path(pid).ok();
    if let Some(p) = &pl {
        let _ = std::fs::remove_file(p);
    }
    let mut paths = gone;
    paths.extend(pl);
    let _ = app.lib.apply_paths(&paths);
    app.go(Route::Home);
    app.reload();
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Insights → Listening, on this profile's own history: every range, its rankings and its Play
/// button, and the line on Home around New Year.
fn listening_checks(app: &Rc<App>, check: &mut dyn FnMut(&str, bool, String), pump: &dyn Fn(u64)) {
    use adw::prelude::*;
    use crate::pages::listening::{now_ms, open, range_name};
    use vinile_library::listening::{compute, offered, recap_year, Range};
    let now = now_ms();
    let stats = match app.lib.reader().and_then(|c| compute(&c, now, &offered(now))) {
        Ok(s) => s,
        Err(e) => return check("listening: computed", false, format!("{e:#}")),
    };
    let content = || app.window.content().unwrap_or_else(|| app.window.clone().upcast());
    fn labels(w: &gtk::Widget, out: &mut Vec<String>) {
        if let Some(l) = w.downcast_ref::<gtk::Label>().filter(|l| l.is_mapped()) {
            out.push(l.text().into());
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            labels(&ch, out);
            c = ch.next_sibling();
        }
    }
    fn with_class(w: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
        if w.has_css_class(class) && w.is_mapped() {
            return Some(w.clone());
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            if let Some(x) = with_class(&ch, class) {
                return Some(x);
            }
            c = ch.next_sibling();
        }
        None
    }
    open(app, Range::Days30);
    pump(600);
    for l in &stats.0 {
        let name = range_name(l.range);
        match crate::find_button(&content(), &name).and_downcast::<gtk::ToggleButton>() {
            Some(b) => b.set_active(true),
            None => check(&format!("listening: {name} can be picked"), false, "no such button".into()),
        }
        pump(150);
        let mut seen = Vec::new();
        labels(&content(), &mut seen);
        let wanted: Vec<String> = [crate::widgets::fmt_count(l.plays as usize)]
            .into_iter()
            .chain(l.top_artists.iter().map(|a| a.name.clone()))
            .chain(l.top_songs.iter().map(|s| s.title.clone()))
            .collect();
        let missing: Vec<&String> = wanted.iter().filter(|w| l.plays > 0 && !seen.contains(w)).collect();
        check(&format!("listening: {name} shows its plays, artists and songs"), missing.is_empty(), format!("{missing:?}"));
    }
    // The first click on a row of buttons: the press takes the focus into the tab, one tall
    // item, and the page mustn't move, not for a single frame (the click would be lost). Opened on the tab; coming from
    // another tab; and with the page scrolled a little.
    for (how, by) in [("opened on it", 0.0), ("from another tab", 0.0), ("scrolled", 60.0)] {
        app.go(Route::Home);
        pump(300);
        if how == "from another tab" {
            crate::pages::insights::set_tab(crate::pages::insights::QUALITY);
            app.go(Route::Insights);
            pump(400);
            if let Some(b) = crate::find_button(&content(), "Listening").and_downcast::<gtk::ToggleButton>() {
                crate::a11y::note_pointer();
                b.grab_focus();
                b.set_active(true);
            }
        } else {
            open(app, Range::Days30);
        }
        pump(500);
        app.scroll_to(by);
        pump(200);
        let before = app.scroll_here();
        let b = crate::find_button(&content(), "Last 12 months");
        let drawn = Rc::new(std::cell::RefCell::new(Vec::new()));
        let clock = app.window.frame_clock();
        let watch = clock.as_ref().map(|c| {
            let (d, a) = (drawn.clone(), Rc::downgrade(app));
            c.connect_after_paint(move |_| d.borrow_mut().extend(a.upgrade().map(|a| a.scroll_here())))
        });
        crate::a11y::note_pointer();
        let took = b.is_some_and(|b| b.grab_focus());
        pump(300);
        if let (Some(c), Some(id)) = (clock, watch) {
            c.disconnect(id);
        }
        let drawn = drawn.take();
        // (GTK's list may round a place down by a pixel.)
        let still = !drawn.is_empty() && drawn.iter().all(|v| (v - before).abs() < 1.5);
        check(&format!("listening: the first click doesn't move the page ({how})"), took && still && (before - by).abs() < 1.5, format!("at {before}, then drawn at {drawn:?}, focus taken: {took}"));
    }
    // The Play button plays the ranking in its order, and the title leads back here.
    open(app, Range::All);
    pump(400);
    let all = stats.get(Range::All).filter(|l| l.top_songs.iter().filter(|s| s.present).count() > 1);
    if let Some(l) = all {
        let first = l.top_songs.iter().filter(|s| s.present).map(|s| s.track).collect::<Vec<_>>();
        if let Some(b) = with_class(&content(), "sn-tops-play").and_downcast::<gtk::Button>() {
            b.emit_clicked();
        }
        pump(900);
        let (ctx, queue) = {
            let q = app.player().player.queue();
            (q.context_id.clone(), q.current().into_iter().map(|i| i.track_id).chain(q.context_upcoming(20).iter().map(|i| i.track_id)).collect::<Vec<_>>())
        };
        check("listening: Play plays the top songs in order", ctx.as_deref() == Some("insights:all") && queue == first, format!("{ctx:?} {queue:?} for {first:?}"));
        check("listening: the playing title leads back to Insights", crate::source::context_route(app, "insights:all") == Some(Route::Insights), String::new());
        app.player().send(vinile_playback::engine::Command::Stop);
    }
    // Around New Year, Home leads to the year.
    if let Some(y) = recap_year(now) {
        app.go(Route::Home);
        pump(500);
        let b = crate::find_button(&content(), &format!("See your {y}"));
        let enough = stats.get(Range::Year(y)).is_some_and(|l| l.plays >= 20);
        check("listening: Home offers the year when it has plays", b.is_some() == enough, format!("{} with {enough}", b.is_some()));
        if let Some(b) = b {
            b.emit_clicked();
            pump(500);
            let on = crate::find_button(&content(), &y.to_string()).and_downcast::<gtk::ToggleButton>().is_some_and(|b| b.is_active());
            check("listening: Home's button opens the year", app.route() == Route::Insights && on, format!("{:?} {on}", app.route()));
        }
    }
    if let Some(l) = stats.0.iter().find(|l| l.plays > 0) {
        card_checks(app, l, check, pump);
    }
    crate::pages::insights::set_tab(crate::pages::insights::COLLECTION);
}

/// The cards to share: every kind and shape, with little to show and with long names, can be
/// read, and is saved whole. (Copy is left alone: it would change the clipboard.)
fn card_checks(app: &Rc<App>, l: &vinile_library::listening::Listening, check: &mut dyn FnMut(&str, bool, String), pump: &dyn Fn(u64)) {
    use adw::prelude::*;
    use crate::recap::{make, save_to, Card, Choice, Kind, Shape};
    let wait = |got: &dyn Fn() -> bool| {
        for _ in 0..200 {
            if got() {
                return;
            }
            pump(50);
        }
    };
    let card = |l: &vinile_library::listening::Listening, c: Choice| -> anyhow::Result<Card> {
        let got = Rc::new(std::cell::RefCell::new(None));
        let g = got.clone();
        make(app, l, c, true, move |r| *g.borrow_mut() = Some(r));
        wait(&|| got.borrow().is_some());
        got.take().unwrap_or_else(|| Err(anyhow::anyhow!("no answer")))
    };
    // As it is; with the longest names and no genre; with one of each, whose files are gone.
    let mut long = l.clone();
    long.genre = None;
    for a in &mut long.top_artists {
        a.name = format!("{} and the Philharmonic Orchestra of Everywhere 楽団", a.name);
    }
    for s in &mut long.top_songs {
        s.title = format!("{} (Live at the Old Theatre, Remastered) 東京", s.title);
        s.artist = format!("{} featuring Several Others", s.artist);
    }
    let mut one = l.clone();
    one.top_artists.truncate(1);
    one.top_songs.truncate(1);
    one.top_artists.iter_mut().for_each(|a| (a.id, a.cover) = (-1, None));
    one.top_songs.iter_mut().for_each(|s| (s.track, s.present, s.art) = (-1, false, None));
    let dir = std::env::var("PLAYCHECK_SHOTS").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join(format!("vinile-cards-{}", std::process::id())));
    let _ = std::fs::create_dir_all(&dir);
    let mut bad = Vec::new();
    for (what, l) in [("as it is", l), ("long names", &long), ("one of each", &one)] {
        for kind in [Kind::Summary, Kind::Artists, Kind::Songs] {
            for shape in [Shape::Tall, Shape::Square] {
                let c = Choice { kind, shape, app_colour: what == "long names" };
                let name = format!("card {kind:?} {shape:?} {what}");
                let made = match card(l, c) {
                    Ok(m) => m,
                    Err(e) => {
                        bad.push(format!("{name}: {e:#}"));
                        continue;
                    }
                };
                let (contrast, text) = made.contrast.clone().unwrap_or_default();
                if contrast < 4.5 || !made.texts_in_place {
                    bad.push(format!("{name}: contrast {contrast:.1} of “{text}”, in place {}", made.texts_in_place));
                }
                let file = dir.join(format!("{name}.png").replace(' ', "-"));
                let saved = Rc::new(std::cell::RefCell::new(None));
                let s = saved.clone();
                save_to(app, &made.texture, file.clone(), move |r| *s.borrow_mut() = Some(r));
                wait(&|| saved.borrow().is_some());
                let size = image::open(&file).map(|i| (i.width(), i.height())).unwrap_or_default();
                if size != shape.size() {
                    bad.push(format!("{name}: saved as {size:?}, {:?}", saved.borrow()));
                }
            }
        }
    }
    check("cards: 18 cards are readable, whole and saved", bad.is_empty(), bad.join("; "));
    // The dialog shows a card, and another one for another choice.
    crate::recap::open(app, l);
    let window: gtk::Widget = app.window.clone().upcast();
    let ready = || crate::find_button(&window, "Save image…").is_some_and(|b| b.is_sensitive());
    fn shown(w: &gtk::Widget) -> Option<gtk::gdk::Paintable> {
        if let Some(p) = w.downcast_ref::<gtk::Picture>().filter(|p| p.has_css_class("sn-recap-card")) {
            return p.paintable();
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            if let Some(x) = shown(&ch) {
                return Some(x);
            }
            c = ch.next_sibling();
        }
        None
    }
    wait(&ready);
    let first = shown(&window);
    if let Some(b) = crate::find_button(&window, "Square").and_downcast::<gtk::ToggleButton>() {
        b.set_active(!b.is_active());
    }
    wait(&|| shown(&window) != first && ready());
    let second = shown(&window);
    let (w1, h2) = (first.as_ref().map(|p| p.intrinsic_height()), second.as_ref().map(|p| p.intrinsic_height()));
    check("cards: the dialog shows what is chosen", ready() && (w1, h2) == (Some(1920), Some(1080)), format!("{w1:?} then {h2:?}"));
    if let Some(d) = app.window.visible_dialog() {
        d.force_close();
    }
    pump(400);
    if std::env::var("PLAYCHECK_SHOTS").is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Start each kind of radio through the real player and check the queue it lines up.
fn radio_checks(app: &Rc<App>, check: &mut dyn FnMut(&str, bool, String), pump: &dyn Fn(u64)) {
    use vinile_analysis::Mood;
    use vinile_playback::engine::Command;

    use crate::radio::Seed;
    let (first, album, artist, genre) = {
        let s = app.store();
        let sound = app.sound.borrow();
        let ix = &sound.as_ref().unwrap().index;
        let first = s.tracks.iter().find(|t| ix.has_vector(t.id)).map(|t| t.id).unwrap();
        let album = s.tracks[s.track_ix[&first]].album.map(|a| s.albums[a].id).unwrap();
        // The artist with the most tracks (an artist radio can't repeat it within five).
        let artist = s.artists.iter().max_by_key(|a| a.tracks.len()).map(|a| a.id).unwrap();
        let genre = s.genres.iter().max_by_key(|g| g.tracks.len()).map(|g| g.id).unwrap();
        (first, album, artist, genre)
    };
    // (current, next five) from the engine's queue, with its context.
    let queue = || {
        let p = app.player();
        let q = p.player.queue();
        let cur = q.current().map(|i| i.track_id);
        let next: Vec<i64> = q.context_upcoming(10).iter().map(|i| i.track_id).collect();
        (q.context_id.clone(), cur, next)
    };
    let artists_of = |id: i64| -> Vec<i64> {
        let s = app.store();
        s.track_ix.get(&id).map(|&t| s.tracks[t].credits.iter().map(|c| c.0).collect()).unwrap_or_default()
    };
    let seeds = [Seed::Tracks(vec![first]), Seed::Album(album), Seed::Artist(artist), Seed::Genre(genre), Seed::Mood(Mood::Relaxed)];
    for seed in seeds {
        let name = format!("radio {:?}", seed);
        app.start_radio(seed.clone());
        pump(400);
        let (ctx, cur, next) = queue();
        check(&format!("{name}: plays with its context"), ctx.as_deref() == Some(seed.context().as_str()) && cur.is_some(), format!("{ctx:?} {cur:?}"));
        check(&format!("{name}: five lined up"), next.len() == 5, format!("{next:?}"));
        let seq: Vec<i64> = cur.into_iter().chain(next.iter().copied()).collect();
        let distinct: std::collections::HashSet<i64> = seq.iter().copied().collect();
        check(&format!("{name}: no repeats"), distinct.len() == seq.len(), format!("{seq:?}"));
        let clash = (1..seq.len()).find(|&i| {
            let a = artists_of(seq[i]);
            seq[i.saturating_sub(5)..i].iter().any(|p| artists_of(*p).iter().any(|x| a.contains(x)))
        });
        check(&format!("{name}: no artist twice within five"), clash.is_none(), format!("at {clash:?} in {seq:?}"));
        match &seed {
            Seed::Tracks(t) => check(&format!("{name}: starts with the track"), cur == Some(t[0]), format!("{cur:?}")),
            Seed::Artist(a) => check(&format!("{name}: starts with the artist"), cur.is_some_and(|c| artists_of(c).contains(a)), format!("{cur:?}")),
            _ => {}
        }
    }

    // After every track the next five are made again, leaving out what played.
    app.start_radio(Seed::Tracks(vec![first]));
    pump(400);
    let (_, before, next) = queue();
    app.player().send(Command::Next);
    pump(600);
    let (_, cur, again) = queue();
    check("radio: next plays the first lined up", cur.is_some() && cur == next.first().copied(), format!("{cur:?} vs {next:?}"));
    check("radio: five again after a track", again.len() == 5 && !again.contains(&first) && !cur.is_some_and(|c| again.contains(&c)), format!("{again:?}"));
    check("radio: title", crate::panels::context_title(&app.store(), Some(&format!("radio:track:{first}"))).ends_with(" radio"), String::new());
    let _ = before;

    // "Not this mood": out of that mood's radio and lists, saved, and undone.
    let top = app.mood_tracks(Mood::Relaxed, 1);
    if let Some(&t) = top.first() {
        app.set_mood_exclusion(t, Mood::Relaxed, true);
        let saved = app.lib.reader().ok().and_then(|c| vinile_library::Library::mood_exclusions(&c).ok()).unwrap_or_default();
        check("mood: excluded track left out", !app.mood_tracks(Mood::Relaxed, 100).contains(&t), String::new());
        check("mood: exclusion saved", saved.contains(&(t, "relaxed".to_string())), format!("{saved:?}"));
        app.set_mood_exclusion(t, Mood::Relaxed, false);
        check("mood: exclusion undone", app.mood_tracks(Mood::Relaxed, 1) == vec![t], String::new());
    }
    let similar = app.sound.borrow().as_ref().unwrap().index.similar(first, 5, |_| false);
    check("similar: five others", similar.len() == 5 && similar.iter().all(|(t, _)| *t != first), format!("{similar:?}"));
    // Once every analysed track has its MAEST embedding, similarity uses MAEST for all of them.
    let maest = app.lib.reader().ok().and_then(|c| vinile_library::Library::maest_counts(&c, vinile_analysis::maest::VERSION).ok()).unwrap_or_default();
    if app.settings.borrow().analysis_maest && maest.total > 0 && maest.done + maest.failed == maest.total {
        let (space, vectors) = app.sound.borrow().as_ref().map(|s| (s.index.space(), s.index.vectors())).unwrap();
        check("similarity: MAEST once every track has it", space == vinile_radio::Space::Maest && vectors >= maest.done, format!("{space:?}, {vectors} tracks for {} audio", maest.done));
    }
    app.player().send(Command::Stop);
    pump(100);
}

fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        while glib::MainContext::default().iteration(false) {}
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Generated playlists on the scratch library: their pages, Save as playlist, Continue playing
/// (through the real player) and "not this mood" from a mood mix.
fn mix_checks(app: &Rc<App>, pid: i64, check: &mut dyn FnMut(&str, bool, String), pump: &dyn Fn(u64)) {
    use vinile_playback::engine::Command;
    let set = app.mixes();
    check("mixes: some are made", !set.mixes.is_empty(), String::new());
    app.go(Route::Explore);
    check("page Explore", app.route() == Route::Explore, format!("{:?}", app.route()));
    let mut kinds = std::collections::HashSet::new();
    for m in &set.mixes {
        if kinds.insert(std::mem::discriminant(&m.kind)) {
            app.go(Route::Mix(m.id.clone()));
            check(&format!("page mix {}", m.id), app.route() == Route::Mix(m.id.clone()), format!("{:?}", app.route()));
        }
    }
    // A mix that isn't made today falls back to Explore.
    app.go(Route::Mix("no-such-mix".into()));
    check("unknown mix → Explore", app.route() == Route::Explore, format!("{:?}", app.route()));

    // Save as playlist: the mix's tracks in a new playlist file.
    if let Some(m) = set.mixes.first() {
        let ids: Vec<i64> = { let s = app.store(); m.tracks.iter().map(|&t| s.tracks[t].id).collect() };
        match app.lib.create_playlist("Selftest mix", &ids) {
            Ok(saved) => {
                app.reload();
                let f = file_lines(app, saved);
                check("save mix: every track in the file", f.len() == ids.len(), format!("{} of {}", f.len(), ids.len()));
                let path = app.lib.playlist_path(saved).unwrap();
                let _ = std::fs::remove_file(&path);
                let _ = app.lib.apply_paths(std::slice::from_ref(&path));
                app.reload();
            }
            Err(e) => check("save mix", false, e.to_string()),
        }
    }

    // Continue playing: a playlist left on its second track, three seconds in.
    let ctx = format!("playlist:{pid}");
    let tracks = { let s = app.store(); s.playlists[s.playlist_ix[&pid]].tracks() };
    let other = { let s = app.store(); s.albums.iter().find(|a| !a.tracks.is_empty()).map(|a| (format!("album:{}", a.id), a.tracks.clone())) };
    if tracks.len() >= 3 && let Some((octx, otracks)) = other {
        let second = app.store().tracks[tracks[1]].id;
        app.play(&ctx, &tracks, 0, false);
        pump(700);
        app.player().send(Command::Next);
        pump(700);
        app.player().send(Command::Seek(3.0));
        pump(900);
        app.play(&octx, &otracks, 0, false);
        pump(700);
        let n = app.refresh_continue();
        let item = app.continue_items.borrow().iter().position(|c| c.context == ctx);
        check("continue: the playlist is offered", item.is_some(), format!("{n} items"));
        if let Some(i) = item {
            let c = app.continue_items.borrow()[i].clone();
            check("continue: on its second track", c.point.track_id == second && !c.point.finished && c.note == format!("Track 2 of {}", tracks.len()), format!("{:?} {}", c.point, c.note));
            check("continue: progress between tracks 1 and 2", c.progress > 1.0 / tracks.len() as f64 && c.progress < 2.0 / tracks.len() as f64, format!("{}", c.progress));
            check("continue: a Continue card on Home", { app.go(Route::Home); app.route() == Route::Home }, String::new());
            app.resume(i);
            pump(900);
            let (qctx, cur) = { let p = app.player(); let q = p.player.queue(); (q.context_id.clone(), q.current().map(|x| x.track_id)) };
            let pos = app.player().player.status().position_secs;
            check("continue: resumes the playlist on that track", qctx.as_deref() == Some(ctx.as_str()) && cur == Some(second), format!("{qctx:?} {cur:?}"));
            check("continue: where it stopped", (3.0..6.0).contains(&pos), format!("at {pos:.1} s (saved at {} ms)", c.point.position_ms));
        }
        // Started again from the top: no longer offered.
        app.play(&ctx, &tracks, 0, false);
        pump(300);
        app.play(&octx, &otracks, 0, false);
        pump(300);
        let p = app.lib.reader().ok().and_then(|c| vinile_library::Library::resume_point(&c, &ctx).ok().flatten());
        check("continue: starting again from the top forgets it", p.as_ref().is_none_or(|p| p.heard.len() <= 1 && p.track_id == app.store().tracks[tracks[0]].id), format!("{p:?}"));
        app.player().send(Command::Stop);
        pump(200);
    } else {
        println!("  --   continue playing: skipped (needs a playlist of three tracks and an album)");
    }

    // "Not this mood" from a mood mix takes the track out of today's mix.
    let set = app.mixes();
    if let Some(m) = set.mixes.iter().find(|m| matches!(m.kind, crate::mixes::MixKind::Mood(_))) {
        let crate::mixes::MixKind::Mood(mood) = m.kind else { unreachable!() };
        let t = app.store().tracks[m.tracks[0]].id;
        app.set_mood_exclusion(t, mood, true);
        let again = app.mixes();
        let gone = again.get(&m.id).map(|i| { let s = app.store(); again.mixes[i].tracks.iter().all(|&x| s.tracks[x].id != t) }).unwrap_or(true);
        check("mood mix: “not this mood” takes it out", gone, String::new());
        app.set_mood_exclusion(t, mood, false);
    } else {
        println!("  --   mood mix: skipped (no mood mix on this library)");
    }
}

/// `--mixcheck`: every generated playlist keeps its rules, is the same when made again for
/// the same day, and (with analysis) flows better than the same tracks shuffled. Writes
/// nothing to the music folder (it drops and remakes the kept mixes in the data folder).
pub fn mix_quality(app: &Rc<App>) -> bool {
    use crate::mixes::MixKind;
    let mut ok = true;
    let mut check = |what: &str, cond: bool, detail: String| {
        println!("{} {what}{}", if cond { "  ok  " } else { "  FAIL" }, if cond { String::new() } else { format!(": {detail}") });
        ok &= cond;
    };
    offline_checks(app, &mut check);
    pump(1500); // the analysis snapshot
    let t0 = Instant::now();
    let set = app.mixes();
    println!("  {} mixes in {} ms", set.mixes.len(), t0.elapsed().as_millis());
    let s = app.store();
    for m in &set.mixes {
        let ids: Vec<i64> = m.tracks.iter().map(|&t| s.tracks[t].id).collect();
        let distinct: std::collections::HashSet<i64> = ids.iter().copied().collect();
        let mut per_artist: std::collections::HashMap<i64, usize> = Default::default();
        let mut songs = std::collections::HashSet::new();
        let mut dup_song = None;
        for &t in &m.tracks {
            for c in &s.tracks[t].credits {
                *per_artist.entry(c.0).or_default() += 1;
            }
            if !songs.insert(crate::radio::song_key(&s.tracks[t].title, &s.tracks[t].artist)) {
                dup_song = Some(s.tracks[t].title.clone());
            }
        }
        let most = per_artist.values().copied().max().unwrap_or(0);
        let cap = match m.kind {
            MixKind::Discovery => 1,
            MixKind::Daily(_) => 3,
            MixKind::TopAll | MixKind::TopMonth | MixKind::Recent => usize::MAX,
            _ => 4,
        };
        check(&format!("{}: {} tracks, no repeats", m.id, ids.len()), distinct.len() == ids.len(), format!("{} distinct", distinct.len()));
        if cap < usize::MAX {
            check(&format!("{}: at most {cap} per artist", m.id), most <= cap, format!("{most}"));
            check(&format!("{}: one version of each song", m.id), dup_song.is_none(), format!("{dup_song:?}"));
        }
        if matches!(m.kind, MixKind::Discovery) {
            let played = m.tracks.iter().filter(|&&t| s.plays(t) > 1).count();
            check("discovery: tracks you haven't played", played == 0, format!("{played} played more than once"));
        }
    }
    // Flow: better than the same tracks in random orders.
    if let Some(sound) = app.sound.borrow().as_ref() {
        let w = app.radio_weights();
        let same = |a: i64, b: i64| {
            let (Some(&x), Some(&y)) = (s.track_ix.get(&a), s.track_ix.get(&b)) else { return false };
            s.tracks[x].credits.iter().any(|c| s.tracks[y].credits.iter().any(|d| c.0 == d.0))
        };
        let mut wins = 0;
        let mut tried = 0;
        let mut rng = vinile_radio::Rng::new(9);
        for m in set.mixes.iter().filter(|m| !matches!(m.kind, MixKind::TopAll | MixKind::TopMonth | MixKind::Recent) && m.tracks.len() >= 10) {
            let ids: Vec<i64> = m.tracks.iter().map(|&t| s.tracks[t].id).collect();
            let flowed = vinile_radio::mix::flow_score(&sound.index, &ids, &w, same);
            let mut shuffled_mean = 0.0;
            for _ in 0..5 {
                let mut x = ids.clone();
                for i in (1..x.len()).rev() {
                    x.swap(i, rng.below(i + 1));
                }
                shuffled_mean += vinile_radio::mix::flow_score(&sound.index, &x, &w, same) / 5.0;
            }
            tried += 1;
            if flowed > shuffled_mean {
                wins += 1;
            }
            println!("     {:<16} flow {:>6.2} per step vs shuffled {:>6.2}", m.id, flowed / (ids.len() - 1) as f32, shuffled_mean / (ids.len() - 1) as f32);
        }
        check("flow: every mix beats its tracks shuffled", wins == tried, format!("{wins} of {tried}"));
    } else {
        println!("  --   flow: skipped (no analysis results)");
    }
    drop(s);
    // Kept for the day: made again (read back), then made from scratch — the same lists.
    let lists = |set: &crate::mixes::MixSet| -> Vec<(String, Vec<usize>)> {
        set.mixes.iter().filter(|m| m.rotation != crate::mixes::Rotation::Live && m.kind != MixKind::Discovery).map(|m| (m.id.clone(), m.tracks.clone())).collect()
    };
    let before = lists(&set);
    app.mix_generation.set(app.mix_generation.get() + 1);
    check("kept: read back the same", lists(&app.mixes()) == before, String::new());
    app.forget_mixes();
    let t0 = Instant::now();
    let again = app.mixes();
    println!("  made from scratch in {} ms", t0.elapsed().as_millis());
    let fresh = lists(&again);
    let differ: Vec<&String> = fresh.iter().zip(&before).filter(|(a, b)| a != b).map(|(a, _)| &a.0).collect();
    check("same day, same seed: the same lists", fresh.len() == before.len() && differ.is_empty(), format!("{differ:?}"));
    let title = crate::panels::context_title(&app.store(), Some("mix:discovery"));
    check("queue title of a mix", title == "Discovery", title);
    // "Not this mood" from a mood mix: out of today's mix, and out of the next one made.
    if let Some(m) = again.mixes.iter().find(|m| matches!(m.kind, MixKind::Mood(_))) {
        let MixKind::Mood(mood) = m.kind else { unreachable!() };
        let (id, t) = (m.id.clone(), app.store().tracks[m.tracks[0]].id);
        let has = |set: &crate::mixes::MixSet| set.get(&id).is_some_and(|i| { let s = app.store(); set.mixes[i].tracks.iter().any(|&x| s.tracks[x].id == t) });
        app.set_mood_exclusion(t, mood, true);
        check("not this mood: out of today's mix", !has(&app.mixes()), String::new());
        app.forget_mixes();
        check("not this mood: out of a mix made again", !has(&app.mixes()), String::new());
        app.set_mood_exclusion(t, mood, false);
        app.forget_mixes();
        check("not this mood: undone, it can come back", has(&app.mixes()), String::new());
    }
    ok
}

/// `--playcheck`: what played since the context started and going back to it, autoplay radio
/// after the last track (ending by itself), the bar title's destination, and the cascading
/// "Add to playlist" menu. Plays through the real player (use a silent output).
pub fn play_checks(app: &Rc<App>) -> bool {
    use adw::prelude::*;
    use vinile_playback::engine::{Command, PlayState};

    use crate::player::Panel;
    let mut ok = true;
    let mut check = |what: &str, cond: bool, detail: String| {
        println!("{} {what}{}", if cond { "  ok  " } else { "  FAIL" }, if cond { String::new() } else { format!(": {detail}") });
        ok &= cond;
    };
    offline_checks(app, &mut check);
    pump(1500); // the analysis snapshot
    // PLAYCHECK_SHOTS=<folder>: screenshots of the main moments.
    let shot = |name: &str| {
        if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
            pump(700);
            let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join(format!("{name}.png")), false);
        }
    };
    // The queue panel's list, scrolled to `v`.
    let scroll_queue = |v: f64| {
        // The first scrolled list inside the side panel.
        fn find(w: &gtk::Widget, in_panel: bool) -> Option<gtk::ScrolledWindow> {
            let in_panel = in_panel || w.has_css_class("sn-panel");
            if in_panel && let Some(s) = w.downcast_ref::<gtk::ScrolledWindow>() {
                return Some(s.clone());
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                if let Some(s) = find(&ch, in_panel) {
                    return Some(s);
                }
                c = ch.next_sibling();
            }
            None
        }
        if let Some(s) = app.window.content().and_then(|c| find(&c, false)) {
            s.vadjustment().set_value(v);
        }
    };
    let send = |c: Command| app.player().send(c);
    let q = || {
        let p = app.player();
        let q = p.player.queue();
        (
            q.context_id.clone(),
            q.current().map(|i| i.track_id),
            q.earlier().into_iter().map(|i| i.track_id).collect::<Vec<_>>(),
            q.then().map(|(c, i)| (c.to_string(), i.iter().map(|x| x.track_id).collect::<Vec<_>>())),
        )
    };
    // An album of 5+ tracks, in order.
    let Some((album_id, tracks)) = ({
        let s = app.store();
        s.albums.iter().find(|a| a.tracks.len() >= 5 && a.tracks.len() <= 14).map(|a| (a.id, a.tracks.clone()))
    }) else {
        check("an album of 5 or more tracks", false, String::new());
        return false;
    };
    let ids: Vec<i64> = { let s = app.store(); tracks.iter().map(|&t| s.tracks[t].id).collect() };
    let ctx = format!("album:{album_id}");
    app.settings.borrow_mut().autoplay = true;
    app.play(&ctx, &tracks, 0, false);
    pump(600);
    send(Command::Next);
    pump(500);
    send(Command::Next);
    pump(500);
    let (c, cur, played, _) = q();
    check("played: what played from the album", c.as_deref() == Some(ctx.as_str()) && cur == Some(ids[2]) && played == ids[..2], format!("{c:?} {cur:?} {played:?}"));
    // Sleep: the computer is kept awake while playing, and let go when paused.
    let awake = app.desktop.inhibiting();
    send(Command::Pause);
    wait_for(2000, || app.player().play_state() == PlayState::Paused);
    let released = !app.desktop.inhibiting();
    send(Command::Play);
    wait_for(2000, || app.player().play_state() == PlayState::Playing);
    check("sleep: kept awake while playing, let go when paused", awake && released && app.desktop.inhibiting(), format!("awake {awake}, released {released}"));
    // "Keep playing when the window is closed": the window goes, the music plays on, and
    // opening Vinile again brings the window back.
    let keep = app.settings.borrow().keep_playing_on_close;
    app.settings.borrow_mut().keep_playing_on_close = true;
    app.window.close();
    pump(400);
    let hidden = (app.window.is_visible(), app.desktop.in_background(), app.player().play_state());
    crate::desktop::show(app);
    pump(400);
    app.settings.borrow_mut().keep_playing_on_close = keep;
    check(
        "window: closed while playing, the music plays on until Vinile is opened again",
        hidden == (false, true, PlayState::Playing) && app.window.is_visible() && !app.desktop.in_background(),
        format!("closed: (visible, in background, state) {hidden:?}"),
    );
    // Now Playing waits for a few seconds of playing: the two skipped tracks never went out.
    let sent = app.now_playing_sent.get();
    check("now playing: skipped tracks are not sent", sent != Some(ids[0]) && sent != Some(ids[1]) && sent != Some(ids[2]), format!("{sent:?}"));
    wait_for(7000, || app.now_playing_sent.get() == Some(ids[2]));
    check("now playing: sent after a few seconds of playing", app.now_playing_sent.get() == Some(ids[2]), format!("{:?}", app.now_playing_sent.get()));
    app.player().set_panel(Panel::Queue);
    pump(300);
    shot("1-queue-after-two");
    scroll_queue(0.0);
    shot("2-queue-scrolled-up");
    // Back to the first track: the second is upcoming again.
    send(Command::PlayPlayed(2));
    pump(500);
    let (_, cur, played, _) = q();
    let next = app.player().player.queue().context_upcoming(2).iter().map(|i| i.track_id).collect::<Vec<_>>();
    check("played: back to the first track", cur == Some(ids[0]) && played.is_empty() && next == ids[1..3], format!("{cur:?} {played:?} {next:?}"));

    // Jumps keep the list: a queued track keeps its place whichever way playback moves.
    let extra = { let s = app.store(); (0..s.tracks.len()).find(|t| !tracks.contains(t)) };
    if let Some(x) = extra {
        let xid = app.store().tracks[x].id;
        send(Command::AddToQueue(app.items(&[x])));
        pump(300);
        let shown = || {
            let p = app.player();
            let q = p.player.queue();
            q.earlier().into_iter().chain(q.current()).chain(q.up_next()).chain(q.context_upcoming(usize::MAX)).map(|i| i.track_id).collect::<Vec<_>>()
        };
        let before = shown();
        // Over the queued track and two of the album's.
        send(Command::PlayUpcoming(2));
        pump(500);
        let (_, cur, earlier, _) = q();
        check("jumps: ahead, nothing moves", shown() == before && cur == Some(ids[3]) && earlier == [ids[0], xid, ids[1], ids[2]], format!("{before:?} {:?} {cur:?}", shown()));
        send(Command::PlayPlayed(4));
        pump(500);
        let up: Vec<i64> = app.player().player.queue().up_next().map(|i| i.track_id).collect();
        check("jumps: back, the queued track is next again", shown() == before && q().1 == Some(ids[0]) && up == [xid], format!("{:?} {up:?}", shown()));
        send(Command::RemoveUpcoming(vinile_playback::queue::Slot::UpNext(0)));
        pump(300);
    }

    // Title: the album's page, scrolled to the playing row.
    app.go(Route::Home);
    app.show_playing_source();
    check("title: goes to the album", app.route() == Route::Album(album_id), format!("{:?}", app.route()));
    shot("3-title-to-album");

    // The last track: a radio of the album is lined up after it.
    let last = ids.len() - 1;
    send(Command::PlayUpcoming(last - 1));
    pump(800);
    let (_, cur, _, then) = q();
    check("autoplay: on the last track", cur == Some(ids[last]), format!("{cur:?}"));
    if !app.radio_available() {
        println!("  --   autoplay: skipped (no analysis results in this data folder)");
    } else {
        let radio = format!("radio:album:{album_id}");
        check("autoplay: a radio of the album follows", then.as_ref().is_some_and(|(c, i)| *c == radio && i.len() == 6), format!("{then:?}"));
        shot("4-queue-last-track");
        let items = then.map(|t| t.1).unwrap_or_default();
        check("autoplay: none of the album's tracks", !items.iter().any(|t| ids.contains(t)), format!("{items:?}"));
        // Off: taken away; on again: back.
        app.settings.borrow_mut().autoplay = false;
        app.autoplay_check();
        pump(300);
        check("autoplay: off takes it away", q().3.is_none(), String::new());
        app.settings.borrow_mut().autoplay = true;
        app.autoplay_check();
        pump(300);
        let first = q().3.and_then(|t| t.1.first().copied());
        check("autoplay: on again lines it up", first.is_some(), String::new());
        // The last track ends by itself: the radio carries on without stopping.
        let dur = app.store().tracks[tracks[last]].duration;
        send(Command::Seek((dur - 1.5).max(0.0)));
        pump(3500);
        let (c, cur, played, then) = q();
        let state = app.player().player.status().state;
        check("autoplay: the radio plays after the last track", c.as_deref() == Some(radio.as_str()) && cur == first && state == PlayState::Playing, format!("{c:?} {cur:?} {state:?}"));
        check("autoplay: a new context starts its own played list", played.is_empty() && then.is_none(), format!("{played:?} {then:?}"));
        // Each play is kept with the context it played in.
        send(Command::Next);
        pump(800);
        let hist = app.lib.reader().ok().and_then(|c| vinile_library::Library::history(&c, 5).ok()).unwrap_or_default();
        let of = |t: Option<i64>| hist.iter().find(|e| Some(e.track_id) == t).and_then(|e| e.context.clone());
        check("autoplay: the album's last track counts for the album", of(Some(ids[last])).as_deref() == Some(ctx.as_str()), format!("{:?}", of(Some(ids[last]))));
        check("autoplay: the radio's first track counts for the radio", of(first).as_deref() == Some(radio.as_str()), format!("{:?}", of(first)));
        pump(800);
        let up = app.player().player.queue().context_upcoming(10).len();
        check("autoplay: five lined up, as any radio", up == 5, format!("{up}"));
        let all: Vec<i64> = {
            let p = app.player();
            let q = p.player.queue();
            q.earlier().into_iter().chain(q.current()).chain(q.up_next()).chain(q.context_upcoming(usize::MAX)).map(|i| i.track_id).collect()
        };
        let unique: std::collections::HashSet<i64> = all.iter().copied().collect();
        check("radio: nothing twice in the queue after a skip", unique.len() == all.len(), format!("{all:?}"));
        // Bit-perfect or not: the words match the tech line (the dot has the colour) until
        // hovered; then they take the colour, with the details in the tooltip.
        let (bx, bp, tech) = {
            let p = app.player();
            (p.bar.bp_box.clone(), p.bar.bp.clone(), p.bar.tech.clone())
        };
        if wait_for(4000, || bx.is_visible()) {
            pump(300);
            let (rest, quiet) = (bp.color(), tech.color());
            check("bit-perfect: the words match the tech line", rest == quiet, format!("{rest:?} vs {quiet:?}"));
            bx.set_state_flags(gtk::StateFlags::PRELIGHT, false);
            pump(450);
            let hover = bp.color();
            check("bit-perfect: hovering colours the words, with the details", hover != rest && bx.tooltip_text().is_some(), format!("{hover:?}"));
            shot("5-bitperfect-hover");
            bx.unset_state_flags(gtk::StateFlags::PRELIGHT);
            pump(300);
        } else {
            println!("  --   bit-perfect: no verdict on this output");
        }
        shot("5-radio-after-album");
        let tip = app.player().bar.title.tooltip_text().map(|t| t.to_string());
        check("title: tooltip for a radio", tip.as_deref() == Some("Show the queue"), format!("{tip:?}"));
        app.player().set_panel(Panel::None);
        app.show_playing_source();
        check("title: a radio shows the queue", app.player().current_panel() == Panel::Queue, String::new());
        // Clicked again with the queue open: "Now playing" pulses (and a note explains).
        app.show_playing_source();
        fn has_class(w: &gtk::Widget, classes: &[&str]) -> bool {
            if classes.iter().all(|c| w.has_css_class(c)) {
                return true;
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                if has_class(&ch, classes) {
                    return true;
                }
                c = ch.next_sibling();
            }
            false
        }
        let pulsing = app.window.content().is_some_and(|c| has_class(&c, &["sn-qrow", "now", "flash"]));
        check("title: again with the queue open, Now playing pulses", pulsing && app.player().current_panel() == Panel::Queue, String::new());
        shot("7-radio-title-again");
    }

    // A playlist: its page, and the tooltip names it.
    let pl = { let s = app.store(); s.playlists.iter().find(|p| p.tracks().len() >= 3).map(|p| (p.id, p.title.clone(), p.tracks())) };
    if let Some((pid, title, pt)) = pl {
        let ctx = format!("playlist:{pid}");
        let start = pt.len().min(40) - 1;
        let want = app.store().tracks[pt[start]].id;
        app.play(&ctx, &pt, start, false);
        // The window follows once the player says the track started: on a busy machine
        // (analysis running) opening it can take longer than a moment.
        let started = wait_for(5000, || app.now_playing() == Some(want));
        pump(200);
        let state = || {
            let p = app.player();
            let q = p.player.queue();
            format!("started {started}: queue {:?} at {:?}, window at {:?}, wanted {want}", q.context_id, q.current().map(|i| i.track_id), app.now_playing())
        };
        app.go(Route::Home);
        app.show_playing_source();
        check("title: goes to the playlist", app.route() == Route::Playlist(pid), format!("{:?}; {}", app.route(), state()));
        shot("6-title-to-playlist");
        let tip = app.player().bar.title.tooltip_text().map(|t| t.to_string());
        check("title: tooltip names it", tip.as_deref() == Some(format!("Go to {title}").as_str()), format!("{tip:?}"));
    }
    // Long lists: the playing row ends up in the middle of the view.
    let long = { let s = app.store(); s.playlists.iter().map(|p| (p.id, p.tracks())).filter(|(_, t)| t.len() >= 100).max_by_key(|(_, t)| t.len()) };
    if let Some((pid, pt)) = long {
        let at = pt.len() * 2 / 3;
        let want = app.store().tracks[pt[at]].id;
        app.play(&format!("playlist:{pid}"), &pt, at, false);
        wait_for(5000, || app.now_playing() == Some(want));
        pump(200);
        app.go(Route::Home);
        app.show_playing_source();
        pump(1200);
        let y = app.page_row_y(pt[at]);
        check("title: a long playlist shows the playing row in the middle", y.is_some_and(|(y, h)| y > h * 0.3 && y < h * 0.7), format!("{y:?}"));
        shot("8-long-playlist-middle");
    }
    let n = app.store().tracks.len();
    if n >= 200 {
        let all: Vec<usize> = (0..n).collect();
        let t = n * 2 / 3;
        app.play("library:tracks", &all, t, false);
        pump(600);
        app.go(Route::Home);
        app.show_playing_source();
        pump(1200);
        let y = app.page_row_y(t);
        check("title: Tracks shows the playing row in the middle", app.route() == Route::Tracks && y.is_some_and(|(y, h)| y > h * 0.3 && y < h * 0.7), format!("{y:?}"));
        shot("9-tracks-middle");
    }
    // Sidebar: a click opens a playlist, a double-click plays it — every playlist, long ones
    // too (opening one takes a while, and the second press waits for that).
    let pls: Vec<(i64, usize, String, String, i64)> = {
        let s = app.store();
        s.playlists.iter().enumerate().filter(|(_, p)| p.tracks().len() >= 2).map(|(i, p)| (p.id, i, p.title.clone(), p.file.clone(), s.tracks[p.tracks()[0]].id)).collect()
    };
    let mut t = 1_000_000u32;
    for (pid, i, title, file, first) in pls {
        let click = || match crate::find_button(app.window.upcast_ref(), &file) {
            Some(b) => b.emit_clicked(),
            None => println!("  FAIL sidebar: no button for {file}"),
        };
        app.play(&format!("album:{album_id}"), &tracks, 0, false);
        pump(400);
        app.go(Route::Home);
        // Press, click (it opens), press again 150 ms later by the events' clock, click.
        let before_click = crate::find_button(app.window.upcast_ref(), &file);
        crate::sidebar::playlist_pressed(app, pid, i, t);
        // How long until the opened page is on screen (what a second press waits for).
        let painted = Rc::new(std::cell::Cell::new(false));
        let clock = app.window.frame_clock();
        let p2 = painted.clone();
        let h = clock.as_ref().map(|c| c.connect_after_paint(move |_| p2.set(true)));
        let t0 = Instant::now();
        click();
        while !painted.get() && t0.elapsed().as_millis() < 3000 {
            glib::MainContext::default().iteration(true);
        }
        let opening = t0.elapsed().as_millis();
        // Opening it only moves the highlight: the same button takes the second press.
        let same = crate::find_button(app.window.upcast_ref(), &file);
        check(&format!("sidebar: opening {title} keeps the sidebar (highlight moved)"), same.as_ref().is_some_and(|b| b.has_css_class("current")) && same == before_click, String::new());
        if let (Some(c), Some(h)) = (clock, h) {
            c.disconnect(h);
        }
        crate::sidebar::playlist_pressed(app, pid, i, t + 150);
        click();
        pump(600);
        let (c, cur, _, _) = q();
        check(&format!("sidebar: a double-click plays {title} (opening it took {opening} ms)"), c == Some(format!("playlist:{pid}")) && cur == Some(first), format!("{c:?} {cur:?}"));
        // Two clicks 700 ms apart only open it.
        app.play(&format!("album:{album_id}"), &tracks, 0, false);
        pump(400);
        app.go(Route::Home);
        t += 5000;
        crate::sidebar::playlist_pressed(app, pid, i, t);
        click();
        pump(300);
        crate::sidebar::playlist_pressed(app, pid, i, t + 700);
        click();
        pump(600);
        let (c, _, _, _) = q();
        check(&format!("sidebar: slower clicks only open {title}"), app.route() == Route::Playlist(pid) && c.as_deref() == Some(ctx.as_str()), format!("{:?} {c:?}", app.route()));
        t += 5000;
    }
    // New tracks' "Show" (and Home's "Recently added"): Albums, newest first, this time only.
    fn sort_dropdown(w: &gtk::Widget) -> Option<gtk::DropDown> {
        if let Some(d) = w.downcast_ref::<gtk::DropDown>()
            && d.tooltip_text().as_deref() == Some("Sort albums")
        {
            return Some(d.clone());
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            if let Some(d) = sort_dropdown(&ch) {
                return Some(d);
            }
            c = ch.next_sibling();
        }
        None
    }
    let sort_shown = || app.window.content().and_then(|c| sort_dropdown(&c)).map(|d| d.selected());
    app.go(Route::Home);
    app.show_recently_added();
    pump(300);
    check("new tracks: Show opens Albums by recently added", app.route() == Route::Albums && sort_shown() == Some(3), format!("{:?} {:?}", app.route(), sort_shown()));
    app.go(Route::Home);
    app.go(Route::Albums);
    pump(300);
    check("new tracks: Albums keeps its usual sort otherwise", sort_shown() == Some(0), format!("{:?}", sort_shown()));
    // Insights: an album of mixed quality opens with its odd track out selected.
    fn named(w: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if w.widget_name() == name {
            return Some(w.clone());
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            if let Some(x) = named(&ch, name) {
                return Some(x);
            }
            c = ch.next_sibling();
        }
        None
    }
    let ins = app.lib.reader().and_then(|c| vinile_library::insights::compute(&c));
    match ins.as_ref().ok().and_then(|i| i.quality.mixed_albums.first().cloned()) {
        Some(m) => {
            crate::pages::insights::set_tab(crate::pages::insights::QUALITY);
            app.go(Route::Insights);
            pump(400);
            let row = app.window.content().and_then(|c| named(&c, &format!("mixed-{}", m.album)));
            if let Some(r) = row.as_ref().and_then(|r| r.downcast_ref::<adw::ActionRow>()) {
                adw::prelude::ActionRowExt::activate(r);
            }
            pump(400);
            let odd = { let s = app.store(); s.track_ix.get(&m.odd[0]).copied() };
            let selected = app.page_selected_tracks();
            check(
                "insights: a mixed album opens at its odd track, selected",
                row.is_some() && app.route() == Route::Album(m.album) && odd.is_some_and(|t| selected == vec![t]),
                format!("row {} {:?} odd {odd:?} selected {selected:?}", row.is_some(), app.route()),
            );
            shot("insights-album");
            app.back();
            pump(400);
            check("insights: Back returns to Insights", app.route() == Route::Insights && app.window.content().and_then(|c| named(&c, &format!("mixed-{}", m.album))).is_some(), format!("{:?}", app.route()));
            // Answering something in Insights (a replacement, "Not the same") rebuilds it with
            // fresh numbers: it stays where it was, near the top, the middle or the end.
            let upper = app.scroll_max();
            for share in [0.3, 0.6, 0.95] {
                let v = (upper * share).round();
                app.scroll_to(v);
                pump(500);
                let before = app.scroll_here();
                // As after a click: a row or button on screen has the focus when the page is rebuilt.
                let focused = app.window.content().and_then(|c| {
                    let sw = named(&c, &format!("mixed-{}", m.album))?.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>()?;
                    let h = sw.height() as f32;
                    fn focusable(w: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
                        let mut c = w.first_child();
                        while let Some(ch) = c {
                            if ch.is_mapped() && ch.is_focusable() && (ch.is::<gtk::Button>() || ch.is::<gtk::ListBoxRow>()) {
                                out.push(ch.clone());
                            }
                            focusable(&ch, out);
                            c = ch.next_sibling();
                        }
                    }
                    let mut all = Vec::new();
                    focusable(sw.upcast_ref(), &mut all);
                    all.into_iter()
                        .filter(|b| b.compute_bounds(&sw).is_some_and(|r| r.y() > 40.0 && r.y() + r.height() < h - 40.0))
                        .find(|b| b.grab_focus())
                });
                let had_focus = focused.is_some();
                // Slower than the page takes to settle (a busy computer: analysis running, files
                // arriving): the page must not depend on the numbers coming back in time.
                crate::pages::insights::simulate_slow(1200);
                crate::pages::insights::forget();
                app.refresh();
                pump(2500);
                crate::pages::insights::simulate_slow(0);
                let after = app.scroll_here();
                check(
                    &format!("insights: rebuilt at {:.0}% down, it stays there", share * 100.0),
                    before > 0.0 && (after - before).abs() < 2.0,
                    format!("scrolled {before:.0} → {after:.0} of {upper:.0} (a button had the focus: {had_focus})"),
                );
            }
            // For a look: a list opened on the Tidying up tab.
            if std::env::var("PLAYCHECK_SHOTS").is_ok() {
                crate::pages::insights::set_tab(crate::pages::insights::TIDY);
                app.refresh();
                pump(600);
                fn expander(w: &gtk::Widget, title: &str) -> Option<adw::ExpanderRow> {
                    if let Some(e) = w.downcast_ref::<adw::ExpanderRow>()
                        && e.title() == title
                    {
                        return Some(e.clone());
                    }
                    let mut c = w.first_child();
                    while let Some(ch) = c {
                        if let Some(x) = expander(&ch, title) {
                            return Some(x);
                        }
                        c = ch.next_sibling();
                    }
                    None
                }
                if let Some(e) = app.window.content().and_then(|c| expander(&c, "Albums with more than one year")) {
                    e.set_expanded(true);
                    pump(300);
                    if let Some(sw) = e.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>()
                        && let Some(b) = e.compute_bounds(&sw)
                    {
                        let adj = sw.vadjustment();
                        adj.set_value(adj.value() + f64::from(b.y()) - 60.0);
                    }
                    shot("insights-expanded");
                    e.set_expanded(false);
                }
            }
            crate::pages::insights::set_tab(crate::pages::insights::COLLECTION);
        }
        None => check("insights: computed", ins.is_ok(), format!("{:?}", ins.err())),
    }
    listening_checks(app, &mut check, &pump);
    // Info: an analysed track with no mood standing out says so; one with moods shows chips.
    {
        let (quiet, moody) = {
            let sound = app.sound.borrow();
            let s = app.store();
            let pick = |want: bool| {
                s.tracks
                    .iter()
                    .find(|t| sound.as_ref().is_some_and(|x| x.index.contains(t.id) && x.moods_of(t.id).is_empty() == want))
                    .map(|t| t.id)
            };
            (pick(true), pick(false))
        };
        if let (Some(q), Some(m)) = (quiet, moody) {
            app.player().show_info(Some(q));
            pump(500);
            check("info: no mood stands out, said so", named(app.window.upcast_ref(), "no-mood").is_some(), format!("track {q}"));
            shot("6-info-no-mood");
            app.player().show_info(Some(m));
            pump(500);
            check("info: a track with moods has no such note", named(app.window.upcast_ref(), "no-mood").is_none(), format!("track {m}"));
            app.player().set_panel(Panel::None);
            pump(200);
        } else {
            println!("  --   info moods: no analysed tracks of both kinds");
        }
    }
    // A sorted playlist shows a way back to its own order, beside the filter.
    {
        let pick = app.store().playlists.iter().find(|p| p.tracks().len() >= 3).map(|p| p.id);
        if let Some(pid) = pick {
            app.go(Route::Playlist(pid));
            pump(800);
            let win: gtk::Widget = app.window.clone().upcast();
            fn header(w: &gtk::Widget, text: &str) -> Option<(gtk::Button, gtk::Label)> {
                if let Some(b) = w.downcast_ref::<gtk::Button>()
                    && b.has_css_class("sn-th")
                    && let Some(l) = b.child().and_downcast::<gtk::Label>()
                    && l.text().starts_with(text)
                {
                    return Some((b.clone(), l));
                }
                let mut c = w.first_child();
                while let Some(ch) = c {
                    if let Some(x) = header(&ch, text) {
                        return Some(x);
                    }
                    c = ch.next_sibling();
                }
                None
            }
            let order = named(&win, "original-order").and_downcast::<gtk::Button>();
            let hidden = order.as_ref().is_some_and(|b| !b.is_visible());
            if let (Some(order), Some((title, label))) = (order, header(&win, "TITLE")) {
                title.emit_clicked();
                pump(300);
                check("sort: a sorted playlist shows the way back to its order", hidden && order.is_visible() && order.is_mapped() && label.text() == "TITLE ↑", format!("hidden at first {hidden}, now {} {:?}", order.is_visible(), label.text()));
                shot("sort-playlist-order");
                order.emit_clicked();
                pump(300);
                check("sort: back in the playlist's order, the button gone", !order.is_visible() && label.text() == "TITLE", format!("{} {:?}", order.is_visible(), label.text()));
            } else {
                check("sort: the playlist page has its header and order button", false, format!("hidden {hidden}"));
            }
        }
    }
    // Settings scrolled down: a bar keeps the title and the tabs at the top, and the window
    // drags from it; a tab picked there opens at its top, with both rows on it.
    {
        crate::pages::set_tab(4);
        app.go(Route::Settings);
        pump(700);
        app.scroll_to(app.scroll_max().min(700.0));
        pump(600);
        fn walk(w: &gtk::Widget, f: &mut dyn FnMut(&gtk::Widget)) {
            f(w);
            let mut c = w.first_child();
            while let Some(ch) = c {
                walk(&ch, f);
                c = ch.next_sibling();
            }
        }
        let win: gtk::Widget = app.page_root().unwrap_or_else(|| app.window.clone().upcast());
        // The bar: a revealer holding a window handle around the .sn-sticky row.
        let mut bar: Option<(gtk::Revealer, gtk::Widget)> = None;
        walk(&win, &mut |w| {
            if let Some(r) = w.downcast_ref::<gtk::Revealer>()
                && let Some(h) = r.child().and_downcast::<gtk::WindowHandle>()
                && let Some(row) = h.child().filter(|c| c.has_css_class("sn-sticky"))
            {
                bar = Some((r.clone(), row));
            }
        });
        let tabs_in = |root: &gtk::Widget| {
            let mut v: Vec<gtk::ToggleButton> = Vec::new();
            walk(root, &mut |w| {
                if let Some(b) = w.downcast_ref::<gtk::ToggleButton>() {
                    v.push(b.clone());
                }
            });
            v
        };
        let on = |v: &[gtk::ToggleButton]| v.iter().find(|b| b.is_active()).and_then(|b| b.label()).map(|l| l.to_string());
        match bar {
            Some((rev, row)) => {
                let in_bar = tabs_in(&row);
                let all = tabs_in(&win);
                check(
                    "settings: scrolled down, a bar keeps the title and the tabs (the window drags from it)",
                    rev.reveals_child() && rev.can_target() && row.is_mapped() && in_bar.len() == 7 && on(&in_bar).as_deref() == Some("Online"),
                    format!("shown {} tabs {} on {:?}", rev.reveals_child(), in_bar.len(), on(&in_bar)),
                );
                shot("settings-bar");
                if let Some(b) = in_bar.iter().find(|b| b.label().as_deref() == Some("Backup")) {
                    b.set_active(true);
                }
                pump(700);
                let page_row: Vec<gtk::ToggleButton> = all.iter().filter(|b| !in_bar.contains(b)).cloned().collect();
                check(
                    "settings: a tab picked in the bar opens at its top, both rows on it",
                    app.scroll_here() < 1.0 && on(&in_bar).as_deref() == Some("Backup") && on(&page_row).as_deref() == Some("Backup") && app.page_root().and_then(|p| named(&p, "backup-now")).is_some(),
                    format!("scrolled {:.0}, bar {:?}, page {:?}", app.scroll_here(), on(&in_bar), on(&page_row)),
                );
            }
            None => check("settings: scrolled down, a bar keeps the title and the tabs (the window drags from it)", false, "no bar".into()),
        }
        crate::pages::set_tab(0);
    }
    // A queue change the moment a track starts (autoplay lines up its radio when the last
    // track of something starts) keeps that track: the output still plays the previous one
    // for a moment, and that must not count as "current".
    {
        let pick = {
            let s = app.store();
            s.albums.iter().find(|a| (3..=20).contains(&a.tracks.len())).map(|a| (a.id, a.tracks.clone()))
        };
        if let Some((album, at)) = pick {
            let ctx = format!("album:{album}");
            let last = at.len() - 1;
            let want = app.store().tracks[at[last]].id;
            let mut kept = 0;
            for _ in 0..3 {
                app.play(&ctx, &at, last, false);
                app.player().send(vinile_playback::engine::Command::SetThen(Some(("radio:check".into(), app.items(&at[..2])))));
                pump(1200);
                let (c, cur) = {
                    let p = app.player();
                    let q = p.player.queue();
                    (q.context_id.clone(), q.current().map(|i| i.track_id))
                };
                if c.as_deref() == Some(ctx.as_str()) && cur == Some(want) {
                    kept += 1;
                }
            }
            check("start: a queue change at once keeps the started track", kept == 3, format!("kept {kept} of 3"));
            app.player().send(vinile_playback::engine::Command::SetThen(None));
        }
    }
    // Cover view: the playing album's cover, full size; it flips to the sleeve back, whose
    // tracks are where the pointer finds them even tilted; the next track is marked there;
    // Escape (or going to another page) closes it.
    {
        let pick = {
            let s = app.store();
            s.albums.iter().find(|a| (6..=16).contains(&a.tracks.len()) && a.art.is_some()).map(|a| (a.id, a.tracks.clone()))
        };
        if let Some((album, at)) = pick {
            let tid = |i: usize| app.store().tracks[at[i]].id;
            app.play(&format!("album:{album}"), &at, 1, false);
            wait_for(5000, || app.now_playing() == Some(tid(1)));
            crate::coverview::open(app);
            wait_for(4000, || crate::coverview::state().is_some_and(|s| s.5 > 0));
            pump(400);
            let st = crate::coverview::state().unwrap_or_default();
            check("cover view: opens on the playing album, front up", st.0 && !st.1, format!("{st:?}"));
            let made_for = crate::coverview::detail().map_or(0, |d| d.sides_px);
            check("cover view: the cover made for the card's size on screen (never above its own, nor 1600 px)", st.5 > 0 && made_for > 0 && st.4 as u32 == st.5.min(made_for.clamp(64, 1600)), format!("texture {} of {}, card {made_for} px", st.4, st.5));
            crate::coverview::hold_tilt(-4.0, 6.0);
            pump(250);
            shot("cv-1-front-tilted");
            crate::coverview::flip();
            pump(900);
            let st = crate::coverview::state().unwrap_or_default();
            check("cover view: flips to the sleeve back", st.1, format!("{st:?}"));
            check("cover view: the back lists the album, the playing track marked", st.2 == at.len() && st.3 == Some(tid(1)), format!("{} rows of {}, marked {:?}", st.2, at.len(), st.3));
            crate::coverview::hold_tilt(0.0, 0.0);
            pump(250);
            shot("cv-2-back");
            // Tilted: the point where a row is drawn picks that row.
            crate::coverview::hold_tilt(5.0, -6.0);
            pump(250);
            use gtk::graphene;
            let found = crate::coverview::widgets(tid(3)).and_then(|(view, row)| {
                let row = row?;
                let back = row.ancestor(gtk::Overlay::static_type())?;
                let local = row.compute_bounds(&back)?;
                let m = back.compute_transform(&view)?;
                let p = m.transform_vec4(&graphene::Vec4::new(local.x() + local.width() / 2.0, local.y() + local.height() / 2.0, 0.0, 1.0));
                let (x, y) = (p.x() / p.w(), p.y() / p.w());
                let hit = view.pick(f64::from(x), f64::from(y), gtk::PickFlags::DEFAULT)?;
                Some((hit == row || hit.is_ancestor(&row), x, y))
            });
            check("cover view: a track on the tilted back is where the pointer finds it", found.is_some_and(|f| f.0), format!("{found:?}"));
            shot("cv-3-back-tilted");
            crate::coverview::hold_tilt(0.0, 0.0);
            app.player().send(vinile_playback::engine::Command::Next);
            wait_for(4000, || app.now_playing() == Some(tid(2)));
            pump(300);
            let st = crate::coverview::state().unwrap_or_default();
            check("cover view: the next track is marked on the back", st.3 == Some(tid(2)) && st.1, format!("{:?}", st.3));
            // Halfway through turning back over, for a look at the perspective.
            crate::coverview::flip();
            pump(240);
            if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
                let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join("cv-4-mid-flip.png"), false);
            }
            pump(700);
            // The pointer moves over it: it turns, then settles and stops redrawing.
            crate::coverview::point_at(Some((300.0, 200.0)));
            pump(60);
            let moving = !crate::coverview::is_still();
            crate::coverview::point_at(None);
            pump(1500);
            check("cover view: turns toward the pointer, then stops redrawing", moving && crate::coverview::is_still(), format!("moving {moving}"));
            crate::coverview::close();
            pump(400);
            let st = crate::coverview::state().unwrap_or_default();
            check("cover view: closes and lets go of the big textures", !st.0 && !crate::coverview::is_open() && st.4 == 0, format!("{st:?}"));
            crate::coverview::open(app);
            pump(400);
            app.go(Route::Home);
            pump(400);
            check("cover view: going to a page closes it", !crate::coverview::is_open(), String::new());

            // From an album page: the view opens on that album and stays on it while another
            // plays; a track played from its back makes it follow the player.
            let other = {
                let s = app.store();
                s.albums
                    .iter()
                    .find(|a| a.id != album && (4..=16).contains(&a.tracks.len()) && a.art.is_some())
                    .map(|a| (a.id, a.tracks.clone()))
            };
            if let Some((oa, ot)) = other {
                app.go(Route::Album(oa));
                pump(700);
                let hero = named(app.window.upcast_ref(), "hero-cover");
                check("cover view: an album page's cover opens it, with a hover sign", hero.as_ref().is_some_and(|h| h.has_css_class("sn-cover-hover")), String::new());
                crate::coverview::open_album(app, oa);
                wait_for(3000, || crate::coverview::state().is_some_and(|s| s.0));
                pump(400);
                let st = crate::coverview::state().unwrap_or_default();
                let d = crate::coverview::detail();
                let detail = |d: &Option<crate::coverview::Detail>| d.as_ref().map(|d| format!("album {:?} follow {} go {} glare {:?}", d.album, d.follow, d.go_visible, d.glare)).unwrap_or_default();
                check(
                    "cover view: from its page, that album, nothing marked, no Go to Album",
                    d.as_ref().is_some_and(|d| d.album == Some(oa) && !d.follow && !d.go_visible) && st.3.is_none() && st.2 == ot.len(),
                    format!("{} marked {:?} rows {}", detail(&d), st.3, st.2),
                );
                let before = app.now_playing();
                app.player().send(vinile_playback::engine::Command::Next);
                wait_for(4000, || app.now_playing() != before);
                pump(300);
                let d = crate::coverview::detail();
                check("cover view: stays on that album while another plays", d.as_ref().is_some_and(|d| d.album == Some(oa)), detail(&d));
                let pick = app.store().tracks[ot[1]].id;
                crate::coverview::click_track(pick);
                wait_for(4000, || app.now_playing() == Some(pick));
                pump(300);
                let st = crate::coverview::state().unwrap_or_default();
                let d = crate::coverview::detail();
                check("cover view: a track played from the back is marked, and followed", st.3 == Some(pick) && d.as_ref().is_some_and(|d| d.follow), format!("{} marked {:?}", detail(&d), st.3));
                // The light: on the front when tilted, and on the back too.
                crate::coverview::hold_tilt(-5.0, 6.0);
                pump(100);
                let front = crate::coverview::detail().map_or(0.0, |d| d.glare.0);
                crate::coverview::flip();
                pump(900);
                crate::coverview::hold_tilt(-5.0, 6.0);
                pump(150);
                let back = crate::coverview::detail().map_or(0.0, |d| d.glare.1);
                check("cover view: light catches the front and the back when tilted", front > 0.08 && back > 0.06, format!("front {front:.3} back {back:.3}"));
                shot("cv-5-back-sheen");
                crate::coverview::hold_tilt(0.0, 0.0);
                // The bar's cover closes the view, and says so; then opens it again.
                let bar = &app.player().bar;
                let says = |icon: &str, tip: &str| bar.cover_hint.icon_name().as_deref() == Some(icon) && bar.cover.tooltip_text().as_deref() == Some(tip);
                check("bar cover: while open, its hover sign and tooltip say it closes", says("window-close-symbolic", "Close the cover view"), format!("{:?} {:?}", bar.cover_hint.icon_name(), bar.cover.tooltip_text()));
                app.player().cover_clicked();
                pump(400);
                check("bar cover: a click closes the view, and it says it opens it", !crate::coverview::is_open() && says("view-fullscreen-symbolic", "Look at the cover"), format!("{:?}", bar.cover_hint.icon_name()));
                app.player().cover_clicked();
                pump(400);
                let d = crate::coverview::detail();
                // (Still on that album's page: no Go to Album.)
                check("bar cover: a click opens it again, following the player", crate::coverview::is_open() && d.as_ref().is_some_and(|d| d.follow && !d.go_visible), detail(&d));
                // Hovered, for a look: the bar's cover says "close".
                let bar_box = named(app.window.upcast_ref(), "bar-cover");
                if let Some(b) = &bar_box {
                    b.set_state_flags(gtk::StateFlags::PRELIGHT, false);
                    shot("cover-hover-bar-open");
                    b.unset_state_flags(gtk::StateFlags::PRELIGHT);
                }
                crate::coverview::close();
                pump(400);
                if let Some(b) = &bar_box {
                    b.set_state_flags(gtk::StateFlags::PRELIGHT, false);
                }
                if let Some(h) = named(app.window.upcast_ref(), "hero-cover") {
                    h.set_state_flags(gtk::StateFlags::PRELIGHT, false);
                    shot("cover-hover-hero");
                    h.unset_state_flags(gtk::StateFlags::PRELIGHT);
                }
                if let Some(b) = &bar_box {
                    b.unset_state_flags(gtk::StateFlags::PRELIGHT);
                }

                // The layout: the card centred, its label beside the lower corner.
                let three: Vec<usize> = {
                    let s = app.store();
                    let mut seen = std::collections::HashSet::new();
                    s.albums
                        .iter()
                        .filter(|a| a.art.is_some() && a.tracks.len() >= 2 && a.id != oa)
                        .filter(|a| seen.insert(a.id))
                        .take(3)
                        .map(|a| a.tracks[0])
                        .collect()
                };
                if three.len() == 3 {
                    let (ids, albums): (Vec<i64>, Vec<Option<i64>>) = {
                        let s = app.store();
                        three.iter().map(|&t| (s.tracks[t].id, s.tracks[t].album.map(|a| s.albums[a].id))).unzip()
                    };
                    app.play("library:tracks", &three, 0, false);
                    wait_for(5000, || app.now_playing() == Some(ids[0]));
                    crate::coverview::open(app);
                    wait_for(3000, || crate::coverview::state().is_some_and(|s| s.0));
                    pump(500);
                    let lay = crate::coverview::layout();
                    let cap = crate::coverview::caption_bounds();
                    let win_w = app.window.width() as f32;
                    let ok_layout = match (&lay, &cap) {
                        (Some(l), Some(c)) if l.layout == crate::coverview::Layout::Beside => {
                            let (size, (cx, cy)) = (l.size, l.center);
                            size > 650.0 && (cx - win_w / 2.0).abs() < 2.0 && c.x() >= cx + size / 2.0 + 20.0 && (c.y() + c.height() - (cy + size / 2.0)).abs() < 3.0
                        }
                        _ => false,
                    };
                    check("cover view: card centred and larger, its label beside the lower corner", ok_layout, format!("{lay:?} caption {cap:?} window {win_w}"));
                    // Tilted toward the buttons (the pointer on them), a redraw of just a band
                    // across the card (as when a button is hovered) draws it as a full one does:
                    // front and back.
                    let save = std::env::var("PLAYCHECK_SHOTS").ok().map(std::path::PathBuf::from);
                    let mut worst: Vec<String> = Vec::new();
                    let mut ok_partial = true;
                    for back in [false, true] {
                        if back {
                            crate::coverview::flip();
                            wait_for(2000, crate::coverview::is_still);
                        }
                        crate::coverview::hold_tilt(-4.7, 6.9);
                        pump(300);
                        let Some(cb) = crate::coverview::card_box() else {
                            ok_partial = false;
                            continue;
                        };
                        let mut side_worst = 0f32;
                        for k in [0.5f32, 0.7, 0.85] {
                            let band = gtk::graphene::Rect::new(0.0, (cb.y() + cb.height() * k).floor(), app.window.width() as f32, 40.0);
                            let whole = gtk::graphene::Rect::new(0.0, 0.0, app.window.width() as f32, app.window.height() as f32);
                            let d = crate::coverview::redraw_differs(app.window.upcast_ref(), band, whole, save.as_deref()).unwrap_or(1.0);
                            side_worst = side_worst.max(d);
                        }
                        ok_partial &= side_worst < 0.002;
                        worst.push(format!("{}: {side_worst:.4}", if back { "back" } else { "front" }));
                        if back {
                            crate::coverview::hold_tilt(0.0, 0.0);
                            crate::coverview::flip();
                            wait_for(2000, crate::coverview::is_still);
                        }
                    }
                    check("cover view: redrawing just a band across the tilted card draws it as a full redraw does", ok_partial, format!("share of the band that differs, {}", worst.join(", ")));
                    crate::coverview::hold_tilt(0.0, 0.0);
                    shot("cv-6-beside");
                    // Next, to another album: it comes in from the right as the old one goes left.
                    app.player().send(vinile_playback::engine::Command::Next);
                    wait_for(3000, || crate::coverview::layout().is_some_and(|l| l.swap_dir.is_some()));
                    let dir = crate::coverview::layout().and_then(|l| l.swap_dir);
                    if let Ok(d) = std::env::var("PLAYCHECK_SHOTS") {
                        for (i, ms) in [30, 70, 90].into_iter().enumerate() {
                            pump(ms);
                            let p = crate::coverview::swap_progress().unwrap_or(1.0);
                            let _ = crate::screenshot(&app.window, &std::path::Path::new(&d).join(format!("cv-7-dig-next-{i}-p{:02}.png", (p * 100.0) as i32)), false);
                        }
                    }
                    wait_for(2000, crate::coverview::is_still);
                    let d = crate::coverview::detail();
                    check("cover view: Next slides the next album in from the right", dir == Some(1.0) && d.as_ref().is_some_and(|d| d.album == albums[1]) && crate::coverview::is_still(), format!("dir {dir:?} album {:?} want {:?}", d.as_ref().map(|d| d.album), albums[1]));
                    // The old sleeve sliding past the window's edge draws as if the window went on
                    // (held part-way, so it is well past it, and still clear).
                    // Compared in a strip along the edge it leaves by, clear of the window's
                    // buttons (over the view, top right).
                    let past_edge = |right: bool| {
                        if !crate::coverview::hold_swap(0.8) {
                            return 1.0;
                        }
                        pump(150);
                        let vb = crate::coverview::view_size().unwrap_or((0.0, 0.0));
                        let x = if right { vb.0 - 160.0 } else { 0.0 };
                        let strip = gtk::graphene::Rect::new(x, 60.0, 160.0, (vb.1 - 120.0).max(1.0));
                        let r = crate::coverview::edge_differs(app.window.upcast_ref(), strip).unwrap_or(1.0);
                        crate::coverview::release_swap();
                        r
                    };
                    app.player().send(vinile_playback::engine::Command::Previous);
                    wait_for(3000, || crate::coverview::layout().is_some_and(|l| l.swap_dir.is_some()));
                    let dir = crate::coverview::layout().and_then(|l| l.swap_dir);
                    let edge_front = past_edge(true);
                    wait_for(2000, crate::coverview::is_still);
                    let d = crate::coverview::detail();
                    check("cover view: Previous slides it in from the left", dir == Some(-1.0) && d.as_ref().is_some_and(|d| d.album == albums[0]), format!("dir {dir:?} album {:?}", d.as_ref().map(|d| d.album)));
                    // Turned over: the next album arrives back up too.
                    crate::coverview::flip();
                    pump(900);
                    app.player().send(vinile_playback::engine::Command::Next);
                    wait_for(3000, || crate::coverview::layout().is_some_and(|l| l.swap_dir.is_some()));
                    let edge_back = past_edge(false);
                    if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
                        crate::coverview::hold_swap(0.8);
                        pump(150);
                        let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join("cv-8-dig-back.png"), false);
                        crate::coverview::release_swap();
                    }
                    check("cover view: the old sleeve sliding out past the window's edge draws whole", edge_front < 0.002 && edge_back < 0.002, format!("share that differs: front {edge_front:.4}, back {edge_back:.4}"));
                    wait_for(2000, crate::coverview::is_still);
                    pump(300);
                    let st = crate::coverview::state().unwrap_or_default();
                    check("cover view: turned over, the next album comes back up, its track marked", st.1 && st.3 == Some(ids[1]) && crate::coverview::detail().is_some_and(|d| d.album == albums[1]), format!("{st:?}"));
                    // A smaller window: the sides are made again for the smaller card (once the
                    // size settles), then for the larger one when it is back.
                    let (w0, h0) = (app.window.width(), app.window.height());
                    let made = || (crate::coverview::detail().map_or(0, |d| d.sides_px), crate::coverview::state().map_or(0, |s| s.4));
                    let before = made();
                    let (dw, dh) = app.window.default_size();
                    app.window.set_default_size(w0 - 260, h0 - 160);
                    wait_for(4000, || made().0 > 0 && made().0 < before.0 * 9 / 10 && made().1 < before.1);
                    let smaller = made();
                    app.window.set_default_size(dw, dh);
                    wait_for(4000, || made() == before);
                    let back = made();
                    check("cover view: a smaller window remakes the sides for the smaller card, and back", smaller.0 < before.0 && smaller.1 < before.1 && back == before, format!("card px, texture: {before:?} → {smaller:?} → {back:?} (window {w0}×{h0} → {}×{})", w0 - 260, h0 - 160));
                    crate::coverview::close();
                    pump(400);
                }
            }
        } else {
            println!("  --   cover view: no album of 6-16 tracks with a cover");
        }
    }
    // Backup: this profile backed up and restored onto itself matches every track and adds
    // nothing (no playlists written, settings left alone).
    {
        use vinile_library::backup::{Mode, RestoreOptions};
        let started = std::time::SystemTime::now();
        let dir = crate::backup::dir(app);
        let _ = std::fs::create_dir_all(&dir);
        let zip = dir.join("playcheck-backup.zip");
        let saved: Rc<RefCell<Option<Result<vinile_library::backup::Manifest, String>>>> = Rc::new(RefCell::new(None));
        let s2 = saved.clone();
        crate::backup::back_up_to(app, zip.clone(), false, false, move |_, r| *s2.borrow_mut() = Some(r.map_err(|e| format!("{e:#}"))));
        for _ in 0..300 {
            if saved.borrow().is_some() {
                break;
            }
            pump(100);
        }
        let plays: i64 = app.lib.reader().and_then(|c| Ok(c.query_row("SELECT COUNT(*) FROM play_events", [], |r| r.get(0))?)).unwrap_or(-1);
        let m = saved.borrow().clone();
        check(
            "backup: saved with every play",
            matches!(&m, Some(Ok(m)) if m.counts.plays as i64 == plays && zip.is_file()),
            format!("{m:?} plays {plays}"),
        );
        // What it calls plays are those that count, as Insights and the Plays column count them.
        let counted: i64 = app.lib.reader().and_then(|c| Ok(c.query_row("SELECT COUNT(*) FROM play_events WHERE counted = 1", [], |r| r.get(0))?)).unwrap_or(-1);
        let ins_plays = app.lib.reader().and_then(|c| vinile_library::insights::compute(&c)).map(|i| i.listening.plays()).unwrap_or(-2);
        check(
            "backup: its play count is Insights' (skips and short listens left out)",
            matches!(&m, Some(Ok(m)) if m.counts.counted_plays as i64 == counted && counted == ins_plays),
            format!("backup {:?}, counted {counted}, Insights {ins_plays}, all {plays}", m.as_ref().and_then(|m| m.as_ref().ok()).map(|m| m.counts.counted_plays)),
        );
        let read = vinile_library::backup::read_backup(&zip).and_then(|b| {
            let p = b.preview(&app.lib)?;
            Ok((b, p))
        });
        match read {
            Ok((b, p)) => {
                check("backup: every track matches this library", p.unmatched.is_empty() && p.matched == b.manifest.counts.tracks, format!("{} matched, {} not", p.matched, p.unmatched.len()));
                // The dialog, for a look.
                crate::backup::start_restore(app, zip.clone());
                pump(1500);
                if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
                    pump(500);
                    let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join("restore-dialog.png"), true);
                }
                // A backup holds only the tracks with history, fewer than the library: the
                // preview has to say so (it read as if tracks were missing).
                let found = app
                    .window
                    .visible_dialog()
                    .and_then(|d| named(d.upcast_ref(), "restore-found"))
                    .and_then(|w| w.downcast::<gtk::Label>().ok())
                    .map(|l| l.text().to_string())
                    .unwrap_or_default();
                let history = format!("history for {}", crate::widgets::plural(b.manifest.counts.tracks, "track", "tracks"));
                check(
                    "backup: the preview counts the tracks with history, not the library",
                    found.contains(&history) && found.contains("Tracks without history have nothing to restore"),
                    format!("{found:?} ({} in the backup, {} in the library)", b.manifest.counts.tracks, app.store().tracks.len()),
                );
                if let Some(d) = app.window.visible_dialog() {
                    d.close();
                }
                pump(200);
                let report: Rc<RefCell<Option<vinile_library::backup::RestoreReport>>> = Rc::new(RefCell::new(None));
                let r2 = report.clone();
                crate::backup::restore(app, b, RestoreOptions { mode: Mode::Merge, analysis: false, playlists: false }, false, move |_, r| {
                    if let Ok((r, _)) = r {
                        *r2.borrow_mut() = Some(r.clone());
                    }
                });
                for _ in 0..300 {
                    if report.borrow().is_some() {
                        break;
                    }
                    pump(100);
                }
                let r = report.borrow().clone();
                let after: i64 = app.lib.reader().and_then(|c| Ok(c.query_row("SELECT COUNT(*) FROM play_events", [], |r| r.get(0))?)).unwrap_or(-1);
                check(
                    "backup: restoring it onto itself adds nothing",
                    r.as_ref().is_some_and(|r| r.plays == 0 && r.likes == 0 && r.playlists_written.is_empty()) && after == plays,
                    format!("{r:?} plays {plays} → {after}"),
                );
            }
            Err(e) => check("backup: can be read back", false, format!("{e:#}")),
        }
        // The weekly backup: made when the last one is a week old, keeping the newest 8
        // automatic ones (and nothing else in the folder is touched).
        let week = Duration::from_secs(7 * 86_400);
        let mut fakes = Vec::new();
        for n in 1..=9u32 {
            let p = dir.join(format!("vinile-auto-2000-01-{n:02}.zip"));
            if let Ok(f) = std::fs::File::create(&p) {
                let _ = f.set_modified(std::time::SystemTime::now() - week * (n + 1));
            }
            fakes.push(p);
        }
        let other = dir.join("kept-by-hand.zip");
        if let Ok(f) = std::fs::File::create(&other) {
            let _ = f.set_modified(std::time::SystemTime::now() - week * 20);
        }
        crate::backup::auto_backup(app);
        for _ in 0..300 {
            pump(100);
            if crate::backup::auto_backups(app).first().is_some_and(|(_, t, _)| *t >= started) && crate::backup::auto_backups(app).len() == crate::backup::KEEP_AUTO {
                break;
            }
        }
        let autos = crate::backup::auto_backups(app);
        check(
            "backup: the weekly one is made and the newest 8 are kept",
            autos.len() == crate::backup::KEEP_AUTO && autos[0].1 >= started && !fakes[7].exists() && !fakes[8].exists() && fakes[6].exists() && other.exists(),
            format!("{} automatic, oldest kept {}", autos.len(), fakes[6].exists()),
        );
        crate::backup::auto_backup(app);
        pump(300);
        check("backup: not again within the week", crate::backup::auto_backups(app).len() == crate::backup::KEEP_AUTO, String::new());
        for (p, t, _) in crate::backup::auto_backups(app) {
            if t >= started {
                let _ = std::fs::remove_file(p);
            }
        }
        for p in fakes.iter().chain([&other]) {
            let _ = std::fs::remove_file(p);
        }
        // Leave the profile as it was: the check's backup and the copy saved before restoring.
        let _ = std::fs::remove_file(&zip);
        for (p, t, _) in vinile_library::Library::list_backups(&dir) {
            if t >= started && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("vinile-before-restore-")) {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    header_checks(app, &mut check);
    theme_checks(app, &mut check);
    play_button_checks(app, &mut check);

    // Liked tracks (Home's row): the Tracks page with only liked tracks.
    let liked: Vec<usize> = { let s = app.store(); (0..s.tracks.len()).filter(|&t| s.liked(t)).take(3).collect() };
    if !liked.is_empty() {
        app.play("library:liked", &liked, 0, false);
        pump(500);
        app.go(Route::Home);
        app.show_playing_source();
        check("title: liked tracks open Tracks with Liked on", app.route() == Route::Tracks && crate::pages::collections::liked_shown(), format!("{:?}", app.route()));
    }

    // "Add to playlist" opens beside the menu, in the same style.
    let sec = crate::table::Section::from_tracks(app, "dev", &[0], true);
    let anchor = app.window.content().unwrap();
    let m = crate::menu::track_menu(app, &[(sec, 0)], &anchor, Some((300.0, 300.0)));
    pump(300);
    fn subs(w: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        let mut c = w.first_child();
        while let Some(ch) = c {
            if ch.is::<gtk::PopoverMenu>() {
                out.push(ch.clone());
            }
            subs(&ch, out);
            c = ch.next_sibling();
        }
    }
    let mut found = Vec::new();
    subs(m.upcast_ref(), &mut found);
    check("menu: Add to playlist is a cascading submenu in the menu style", found.len() == 1 && found[0].has_css_class("sn-menu"), format!("{} submenus", found.len()));
    m.popdown();
    send(Command::Stop);
    pump(300);
    ok
}

/// The widgets on screen under `root` that `is` picks.
fn on_screen(root: &gtk::Widget, is: &dyn Fn(&gtk::Widget) -> bool) -> Vec<gtk::Widget> {
    use gtk::prelude::*;
    fn walk(w: &gtk::Widget, is: &dyn Fn(&gtk::Widget) -> bool, out: &mut Vec<gtk::Widget>) {
        if w.is_mapped() && is(w) {
            out.push(w.clone());
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            walk(&ch, is, out);
            c = ch.next_sibling();
        }
    }
    let mut out = Vec::new();
    walk(root, is, &mut out);
    out
}

fn with_class(root: &gtk::Widget, class: &str) -> Vec<gtk::Widget> {
    use gtk::prelude::*;
    on_screen(root, &|w| w.has_css_class(class))
}

/// However far a page is scrolled, its top edge drags the window: by its header, then by the
/// bar that replaces it.
fn header_checks(app: &Rc<App>, check: &mut dyn FnMut(&str, bool, String)) {
    use gtk::prelude::*;
    for r in [Route::Home, Route::Recents, Route::Explore, Route::Tracks, Route::Albums, Route::Artists, Route::Genres, Route::Settings, Route::Insights] {
        app.go(r.clone());
        pump(300);
        let Some(pl) = app.page_list() else { continue };
        let adj = pl.scroller.vadjustment();
        let end = (adj.upper() - adj.page_size()).min(300.0);
        let (mut bare, mut y) = (Vec::new(), 0.0);
        while y <= end {
            adj.set_value(y);
            pump(50);
            let handle = pl.root.pick(8.0, 4.0, gtk::PickFlags::DEFAULT).and_then(|w| w.ancestor(gtk::WindowHandle::static_type()));
            if handle.is_none() {
                bare.push(y as i32);
            }
            y += 20.0;
        }
        let bar = with_class(pl.root.upcast_ref(), "sn-sticky").len();
        check(&format!("header: {r:?} drags the window from its top at any scroll"), bare.is_empty() && (end < 300.0 || bar == 1), format!("not at {bare:?} of 0 to {end}, bar {bar}"));
        adj.set_value(0.0);
    }
    // Recents' filters, in the page and in the bar.
    app.go(Route::Recents);
    pump(300);
    let Some(pl) = app.page_list() else { return };
    let chips = |class: &str| with_class(pl.root.upcast_ref(), class).first().map(|b| with_class(b, "sn-chip-btn")).unwrap_or_default();
    let on = |v: &[gtk::Widget]| v.iter().filter_map(|b| b.downcast_ref::<gtk::ToggleButton>()).find(|b| b.is_active()).and_then(|b| b.label()).map(|l| l.to_string());
    let in_page = chips("sn-filterbar");
    pl.scroller.vadjustment().set_value(600.0);
    pump(400);
    let in_bar = chips("sn-sticky");
    if let Some(b) = in_bar.get(1).and_then(|b| b.downcast_ref::<gtk::ToggleButton>()) {
        b.set_active(true);
    }
    pump(400);
    let at = pl.scroller.vadjustment().value();
    check(
        "recents: a filter picked in the bar opens at its top, both rows on it",
        in_bar.len() == 6 && on(&in_bar).as_deref() == Some("Albums") && on(&in_page).as_deref() == Some("Albums") && at == 0.0,
        format!("bar {:?}, page {:?}, at {at}", on(&in_bar), on(&in_page)),
    );
}

/// Every Play button turns into Pause while what it plays is playing, and pauses it.
fn play_button_checks(app: &Rc<App>, check: &mut dyn FnMut(&str, bool, String)) {
    use gtk::prelude::*;
    use vinile_playback::engine::{Command, PlayState};

    use crate::search::{Top, search};

    let says = |b: &gtk::Button| b.tooltip_text().map(|t| t.to_string()).unwrap_or_default();
    let state = |s: PlayState| wait_for(3000, || app.player().play_state() == s);
    // Play, Pause, Play again: what the button says each time, and whether the player followed.
    let round = |b: &gtk::Button| {
        let mut said = vec![says(b)];
        let mut followed = true;
        for s in [PlayState::Playing, PlayState::Paused, PlayState::Playing] {
            b.emit_clicked();
            followed &= state(s);
            pump(200);
            said.push(says(b));
        }
        (followed && said == ["Play", "Pause", "Play", "Pause"], format!("{said:?}, followed {followed}"))
    };
    let button = |root: &gtk::Widget, class: &str, n: usize| with_class(root, class).get(n).and_then(|w| w.clone().downcast::<gtk::Button>().ok());
    let stop = || {
        app.player().send(Command::Stop);
        state(PlayState::Stopped);
        pump(100);
    };

    // The top result: two tracks, and something that isn't a track.
    let (mut tracks, mut other) = (Vec::new(), None);
    {
        let s = app.store();
        let titles = s.tracks.iter().take(400).map(|t| t.title.clone());
        for q in titles.chain(s.artists.iter().take(100).map(|a| a.name.clone())) {
            match search(&s, &q).top {
                Some(Top::Track(t)) if tracks.len() < 2 && tracks.iter().all(|(_, id)| *id != s.tracks[t].id) => tracks.push((q, s.tracks[t].id)),
                Some(Top::Artist(_) | Top::Album(_)) if other.is_none() => other = Some(q),
                _ => {}
            }
            if tracks.len() == 2 && other.is_some() {
                break;
            }
        }
    }
    let top = |q: &str| {
        app.go(Route::Home);
        crate::pages::set_search(q);
        app.go(Route::Search);
        pump(300);
        let card = app.page_root().and_then(|r| with_class(&r, "sn-top-result").into_iter().next())?;
        button(&card, "sn-primary", 0)
    };
    stop();
    if let [(a, id), (b, _)] = &tracks[..] {
        if let Some(play) = top(a) {
            let (ok, detail) = round(&play);
            let label = play.child().and_then(|c| c.last_child()).and_downcast::<gtk::Label>().map(|l| l.text().to_string());
            check("search: the top result's button turns into Pause, and pauses it", ok && app.now_playing() == Some(*id) && label.as_deref() == Some("Pause"), format!("{detail}, label {label:?}"));
        } else {
            check("search: the top result has a button", false, a.clone());
        }
        let said = top(b).map(|b| says(&b));
        check("search: another track's button still says Play", said.as_deref() == Some("Play"), format!("{said:?}"));
    }
    if let Some(q) = other {
        stop();
        let (ok, detail) = top(&q).map(|b| round(&b)).unwrap_or_default();
        check("search: so does an artist's or an album's", ok, format!("{q:?}: {detail}"));
    }

    // Cards: only the card that plays changes.
    stop();
    app.go(Route::Albums);
    pump(600);
    let root = || app.page_root().unwrap_or_else(|| app.window.clone().upcast());
    if let Some(b) = button(&root(), "sn-card-play", 1) {
        let (ok, detail) = round(&b);
        let pausing = with_class(&root(), "sn-card-play").iter().filter(|w| w.tooltip_text().as_deref() == Some("Pause")).count();
        check("cards: the playing album's button pauses it, the others say Play", ok && pausing == 1, format!("{detail}, {pausing} say Pause"));
    } else {
        check("cards: a Play button", false, String::new());
    }

    // Rows: the same on the playing track, which goes on from where it was.
    stop();
    let album = {
        let s = app.store();
        s.albums.iter().find(|a| a.tracks.len() >= 3).map(|a| (a.id, s.tracks[a.tracks[2]].id))
    };
    if let Some((al, id)) = album {
        app.go(Route::Album(al));
        pump(500);
        let (ok, detail) = button(&root(), "sn-hover-play", 2).map(|b| round(&b)).unwrap_or_default();
        let rows = with_class(&root(), "sn-hover-play").iter().filter(|w| w.tooltip_text().as_deref() == Some("Pause")).count();
        let hero = button(&root(), "sn-primary", 0).map(|b| says(&b));
        check(
            "rows: the playing track's button pauses it, and the album's own follows",
            ok && app.now_playing() == Some(id) && rows == 1 && hero.as_deref() == Some("Pause"),
            format!("{detail}, {rows} rows say Pause, the album {hero:?}"),
        );
    }
    stop();
}

/// The accent: the artwork's, one picked by hand, and back. Seen on the playing track's title,
/// which is drawn in it.
fn theme_checks(app: &Rc<App>, check: &mut dyn FnMut(&str, bool, String)) {
    use gtk::prelude::*;
    use vinile_playback::engine::{Command, PlayState};

    use crate::settings::{AccentFrom, Background, HeaderTint};

    let Some((al, tracks, palette)) = ({
        let s = app.store();
        s.albums.iter().filter(|a| a.tracks.len() >= 3).find_map(|a| Some((a.id, a.tracks.clone(), s.tracks[a.tracks[0]].art.as_ref()?.palette)))
    }) else {
        return;
    };
    app.play(&format!("album:{al}"), &tracks, 0, false);
    wait_for(3000, || app.player().play_state() == PlayState::Playing);
    app.go(Route::Album(al));
    pump(500);
    let title = app.page_root().and_then(|r| on_screen(&r, &|w| w.has_css_class("sn-row-title") && w.has_css_class("playing")).into_iter().next());
    let shown = || {
        pump(300);
        title.as_ref().map(|t| crate::theme::from_rgba(&t.color()))
    };
    let before = app.settings.borrow().clone();
    let set = |from: AccentFrom, colour: &str| {
        {
            let mut s = app.settings.borrow_mut();
            (s.accent_from, s.accent_color) = (from, colour.to_string());
            (s.header_tint, s.background) = (HeaderTint::Neutral, Background::Grey);
        }
        app.apply_theme();
    };
    set(AccentFrom::Artwork, "#5fd0c0");
    let art = shown();
    set(AccentFrom::Chosen, "#5fd0c0");
    let picked = shown();
    set(AccentFrom::Artwork, "#5fd0c0");
    let back = shown();
    check(
        "accent: from the artwork, picked by hand, and back, at once on the page that is open",
        art == Some(palette.accent) && picked == Some(crate::palette::accent_of([0x5f, 0xd0, 0xc0])) && back == art && picked != art,
        format!("artwork {art:?} (the cover's {:?}), picked {picked:?}, back {back:?}", palette.accent),
    );
    *app.settings.borrow_mut() = before;
    app.apply_theme();
    app.player().send(Command::Stop);
    wait_for(3000, || app.player().play_state() == PlayState::Stopped);
}

/// Settings → Phone with the pretend phone of `vinile-sync`'s examples, found on the network as a
/// real one is. Only when asked for (`SELFTEST_ONLY=phone-network`): check runs stay off the
/// network. It prints the code for the phone to be given, and then when to do something there and
/// ask for a sync.
fn phone_network_checks(app: &Rc<App>, check: &mut dyn FnMut(&str, bool, String)) {
    use adw::prelude::*;
    let on_page = |name: &str| app.page_root().and_then(|p| named(&p, name));
    let last = || app.phone.view().and_then(|v| v.phone).and_then(|p| p.last);
    app.phone.look.set(true);
    crate::pages::set_tab(5);
    app.go(Route::Settings);
    wait_for(5000, || on_page("phone-pair").is_some());
    if let Some(row) = on_page("phone-pair") {
        row.emit_by_name::<()>("activated", &[]);
    }
    wait_for(8000, || app.phone.code().is_some());
    println!("phone: pair {}", app.phone.code().map(|c| c.text()).unwrap_or_default());
    let paired = wait_for(30_000, || app.window.visible_dialog().is_none() && on_page("phone-sync").is_some());
    check("phone: found on the network with the code, and paired", paired, format!("{:?}", app.phone.view().and_then(|v| v.phone)));
    if !paired {
        return;
    }
    if let Some(b) = on_page("phone-sync").and_downcast::<gtk::Button>() {
        b.emit_clicked();
    }
    let all = app.store().tracks.len();
    let copied = wait_for(30_000, || app.phone.syncing().is_none() && last().is_some_and(|l| l.files.copied == all));
    check("phone: every song copied", copied, format!("{all} here, {:?}, {:?}", last(), app.phone.trouble()));
    println!("phone: now you");
    let came = wait_for(30_000, || app.phone.syncing().is_none() && last().is_some_and(|l| l.came.any()));
    check("phone: it asked through the network, and what was done there came back", came, format!("{:?}, {:?}", last(), app.phone.trouble()));
}

/// A slow connection to `to`, as on a weak Wi-Fi: some 15 MB/s for each thing copied at once.
fn slow_road(to: std::net::SocketAddr) -> std::io::Result<std::net::SocketAddr> {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    let door = TcpListener::bind("127.0.0.1:0")?;
    let at = door.local_addr()?;
    let carry = |mut from: TcpStream, mut into: TcpStream| {
        std::thread::spawn(move || {
            let mut b = vec![0; 64 * 1024];
            while let Ok(n @ 1..) = from.read(&mut b) {
                if into.write_all(&b[..n]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            let _ = (from.shutdown(Shutdown::Both), into.shutdown(Shutdown::Both));
        });
    };
    std::thread::spawn(move || {
        for a in door.incoming().flatten() {
            let Ok(b) = TcpStream::connect(to) else { continue };
            if let (Ok(a2), Ok(b2)) = (a.try_clone(), b.try_clone()) {
                carry(a, b);
                carry(b2, a2);
            }
        }
    });
    Ok(at)
}

/// Settings → Phone with a pretend phone in this program: paired with the code, synced by hand
/// and because the phone asks, less music chosen, many songs gone, and unpaired. It makes some
/// songs (copies of one that is there) in the scratch music folder, and removes them again.
fn phone_checks(app: &Rc<App>, check: &mut dyn FnMut(&str, bool, String)) {
    use adw::prelude::*;
    use std::sync::Arc;
    use vinile_sync::find::Seen;
    use vinile_sync::phone::Song;
    use vinile_sync::{Listener, Patience, Phone, PhoneOptions};

    let shot = |name: &str| {
        if let Ok(dir) = std::env::var("PLAYCHECK_SHOTS") {
            pump(500);
            let _ = crate::screenshot(&app.window, &std::path::Path::new(&dir).join(format!("{name}.png")), app.window.visible_dialog().is_some());
        }
    };
    let on_page = |name: &str| app.page_root().and_then(|p| named(&p, name));
    let in_dialog = |name: &str| app.window.visible_dialog().and_then(|d| named(d.upcast_ref(), name));
    let text = |name: &str| on_page(name).map(|w| crate::a11y::text_of(&w)).unwrap_or_default();
    let press = |w: Option<gtk::Widget>| match w {
        Some(w) if w.is::<gtk::Button>() => w.downcast_ref::<gtk::Button>().unwrap().emit_clicked(),
        Some(w) => w.emit_by_name::<()>("activated", &[]),
        None => {}
    };
    let answer = |button: &str| {
        let is = |b: &gtk::Widget| b.is::<gtk::Button>() && crate::a11y::text_of(b) == button;
        let find = || app.window.visible_dialog().and_then(|d| on_screen(d.upcast_ref(), &is).into_iter().next());
        wait_for(3000, || find().is_some());
        press(find());
        wait_for(3000, || app.window.visible_dialog().is_none())
    };
    let idle = || app.phone.syncing().is_none();
    let synced = || wait_for(30_000, idle) && { pump(300); true };
    let last = || app.phone.view().and_then(|v| v.phone).and_then(|p| p.last);

    // A song of its own, and 25 copies that will go.
    let Some(song) = app.store().tracks.iter().map(|t| app.lib.root().join(&t.rel)).filter(|p| p.is_file()).min_by_key(|p| p.metadata().map_or(u64::MAX, |m| m.len())) else { return };
    let ext = song.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = app.lib.root().join("Zz pretend phone");
    let _ = std::fs::create_dir_all(&dir);
    for i in 0..25 {
        let _ = std::fs::copy(&song, dir.join(format!("copy {i:02}.{ext}")));
    }
    let copies = |app: &App| app.store().tracks.iter().filter(|t| t.rel.starts_with("Zz pretend phone/")).count();
    wait_for(20_000, || copies(app) == 25);
    let all = app.store().tracks.len();
    let own = app.lib.paths().data.join("pretend-phone");
    let _ = std::fs::create_dir_all(own.join("Music"));
    let mut o = PhoneOptions::new(&own.join("data"), &own.join("Music"));
    o.name = "Pretend & co".into();
    let (phone, door) = match Phone::open(o).map(Arc::new).and_then(|p| Ok((p.clone(), Listener::open(p, "127.0.0.1:0".parse()?, Patience::default(), |_| {})?))) {
        Ok(x) => x,
        Err(e) => return check("phone: a pretend one", false, format!("{e:#}")),
    };
    let here = || {
        let all = phone.library().and_then(|lib| lib.reader().ok()).and_then(|c| {
            let ids: Vec<i64> = c.prepare("SELECT id FROM tracks WHERE missing_since IS NULL").ok()?.query_map([], |r| r.get(0)).ok()?.flatten().collect();
            Some(ids.into_iter().filter(|t| matches!(phone.song(*t), Ok(Song::Here(_)))).collect::<Vec<i64>>())
        });
        all.unwrap_or_default()
    };
    let announce = || {
        if let Some(a) = door.announcement() {
            crate::phone::seen(app, Seen { id: a.id, at: vec![door.address()], want: a.want, by_hand: a.by_hand });
        }
    };

    crate::pages::set_tab(5);
    app.go(Route::Settings);
    check("phone: none paired at first, and the page offers it", wait_for(5000, || on_page("phone-pair").is_some()), format!("{copies} copies", copies = copies(app)));
    press(on_page("phone-pair"));
    let code = wait_for(8000, || in_dialog("phone-code").is_some_and(|w| w.is_mapped()));
    pump(300);
    check("phone: a code to scan", code && app.phone.code().is_some(), format!("{code}"));
    shot("phone-code");
    // The one without a phone that looked for it: typed in, with nobody there.
    let wait_text = || in_dialog("phone-wait").map(|w| crate::a11y::text_of(&w)).unwrap_or_default();
    let waits = wait_text();
    crate::phone::code_at(app, "127.0.0.1:9".parse().unwrap());
    wait_for(5000, || wait_text().contains("wasn't found"));
    check("phone: the code says how long it works, and that no phone is there", waits.contains("4 more minutes") && wait_text().contains("wasn't found"), format!("{waits:?}, then {:?}", wait_text()));
    if let Some(i) = app.phone.code() {
        door.pair(i);
    }
    announce();
    let closed = wait_for(8000, || app.window.visible_dialog().is_none());
    wait_for(5000, || on_page("phone-sync").is_some());
    let v = app.phone.view().unwrap_or_default();
    check(
        "phone: scanned and paired, the whole library chosen, nothing copied yet",
        closed && v.phone.as_ref().is_some_and(|p| p.name == "Pretend & co" && p.last.is_none()) && v.chosen.everything && v.size.0 == all && phone.computer().ok().flatten().is_some() && here().is_empty(),
        format!("closed {closed}, {v:?}"),
    );
    let key = app.settings_path.with_file_name("secrets.json");
    let private = std::fs::metadata(&key).is_ok_and(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777 == 0o600);
    check("phone: a check's key stays in its own folder", private, format!("{}", key.display()));
    // The first sync is the user's to start.
    announce();
    pump(300);
    check("phone: the first sync isn't started by the phone", idle() && last().is_none(), format!("{:?}", last()));
    shot("phone-paired");
    // Over a slow connection, to see it under way and stop it.
    let Ok(road) = slow_road(door.address()) else { return check("phone: a slow connection", false, String::new()) };
    if let Some(a) = door.announcement() {
        crate::phone::seen(app, Seen { id: a.id, at: vec![road], want: a.want, by_hand: a.by_hand });
    }
    press(on_page("phone-sync"));
    let moving = wait_for(10_000, || here().len() > 2 && text("phone-progress").contains(" of "));
    pump(300);
    let (progress, button) = (text("phone-progress"), text("phone-sync"));
    shot("phone-copying");
    check(
        "phone: how far it is, while it copies",
        moving && progress.contains(&format!("of {all}")) && button == "Stop" && on_page("phone-last").is_none_or(|_| last().is_none()),
        format!("moving {moving}, {progress:?}, button {button:?}"),
    );
    press(on_page("phone-sync"));
    let done = wait_for(3000, idle);
    pump(300);
    let some = here().len();
    check(
        "phone: stopped halfway, what arrived stays, and that is no failure",
        done && some > 2 && some < all && app.phone.trouble().is_none() && text("phone-sync") == "Sync now",
        format!("done {done}, {some} of {all}, {:?}, {:?}", app.phone.trouble(), text("phone-last")),
    );
    shot("phone-stopped");
    announce();
    press(on_page("phone-sync"));
    let done = synced();
    let rest = last().map_or(0, |l| l.files.copied);
    check(
        "phone: the next sync copies only the rest, and the page says so",
        done && rest + some == all && here().len() == all && text("phone-last").contains(&format!("{} copied", crate::widgets::plural(rest, "song", "songs"))),
        format!("{} of {all}, {rest} now, {:?}", here().len(), text("phone-last")),
    );
    shot("phone-synced");

    // Done on the phone: it comes back when the phone asks, without a word here.
    let songs = here();
    let (a, b) = (songs[0], songs[1]);
    let liked = app.store().track_ix.get(&a).is_some_and(|&t| app.store().liked(t));
    let now = glib::real_time() / 1000;
    let event = vinile_library::plays::PlayEvent { track_id: b, started_at_ms: now - 90_000, ms_played: 80_000, duration_ms: Some(80_000), context: None, end: vinile_library::plays::End::Finished };
    let did = [phone.set_like(a, !liked).err(), phone.record_play(&event).err(), phone.create_playlist("From the phone", &[a, b]).err()];
    let plays = || app.lib.reader().and_then(|c| Ok(c.query_row("SELECT COUNT(*) FROM play_events", [], |r| r.get::<_, i64>(0))?)).unwrap_or(-1);
    let before = plays();
    app.settings.borrow_mut().phone_auto_sync = false;
    door.want_sync(false);
    announce();
    pump(300);
    let quiet = idle() && plays() == before;
    door.want_sync(true);
    announce();
    let began = !idle();
    let done = synced();
    app.settings.borrow_mut().phone_auto_sync = true;
    let store = app.store();
    let list = store.playlists.iter().find(|p| p.title == "From the phone").map(|p| (p.id, p.entries.len()));
    let file = list.map(|(id, _)| file_lines(app, id).len());
    check(
        "phone: with that turned off, only its button makes it sync; its like, play and playlist are here at once",
        quiet && began && done && did.iter().all(Option::is_none) && store.track_ix.get(&a).is_some_and(|&t| store.liked(t) != liked) && plays() == before + 1 && file == Some(2),
        format!("quiet {quiet}, began {began}, {did:?}, list {list:?}, lines {file:?}, plays {before} → {}", plays()),
    );
    check("phone: the page says what came back", text("phone-last").contains("1 play, 1 like and 1 playlist change came back."), text("phone-last"));
    drop(store);
    announce();
    pump(200);
    check("phone: what it asked for before isn't done twice", idle(), String::new());

    // Less than everything.
    if let Some(r) = on_page("phone-all").and_downcast::<adw::SwitchRow>() {
        r.set_active(false);
    }
    wait_for(3000, || on_page("phone-playlists").is_some() && app.phone.view().is_some_and(|v| v.size.0 == 0));
    press(on_page("phone-playlists"));
    let is_check = |w: &gtk::Widget| w.is::<gtk::CheckButton>() && crate::a11y::text_of(w).contains("From the phone");
    let find = || app.window.visible_dialog().and_then(|d| on_screen(d.upcast_ref(), &is_check).into_iter().next());
    wait_for(3000, || find().is_some());
    if let Some(c) = find().and_downcast::<gtk::CheckButton>() {
        c.set_active(true);
    }
    pump(100);
    let total = in_dialog("phone-total").map(|w| crate::a11y::text_of(&w)).unwrap_or_default();
    shot("phone-choose");
    if let Some(d) = app.window.visible_dialog() {
        d.close();
    }
    let chosen = wait_for(3000, || app.phone.view().is_some_and(|v| v.size.0 == 2));
    pump(300);
    check("phone: one playlist chosen", chosen && total.contains("2 songs") && text("phone-size").contains("for 2 songs"), format!("{total:?}, {:?}", text("phone-size")));
    shot("phone-some");
    press(on_page("phone-sync"));
    let done = synced();
    check("phone: the rest is deleted there, not here", done && here().len() == 2 && app.store().tracks.len() == all && song.is_file(), format!("{} there, {} here", here().len(), app.store().tracks.len()));

    // The same list with the keyboard.
    press(on_page("phone-artists"));
    wait_for(3000, || app.window.visible_dialog().is_some());
    pump(300);
    let mut stops = Vec::new();
    for _ in 0..3 {
        crate::a11y::press_tab(app, true);
        pump(60);
        stops.extend(gtk::prelude::GtkWindowExt::focus(&app.window).filter(|f| f.is::<gtk::CheckButton>()).map(|f| crate::a11y::text_of(&f)));
    }
    let first = stops.first().cloned();
    stops.sort();
    stops.dedup();
    check("phone: Tab goes from the search to each artist's box", stops.len() >= 2, format!("{stops:?}, first {first:?}"));
    if let Some(d) = app.window.visible_dialog() {
        d.close();
    }
    pump(300);

    // All of it again, and then many songs go.
    if let Some(r) = on_page("phone-all").and_downcast::<adw::SwitchRow>() {
        r.set_active(true);
    }
    wait_for(3000, || app.phone.view().is_some_and(|v| v.size.0 == all));
    press(on_page("phone-sync"));
    synced();
    let _ = std::fs::remove_dir_all(&dir);
    wait_for(20_000, || copies(app) == 0);
    door.want_sync(false);
    announce();
    synced();
    wait_for(3000, || on_page("phone-delete").is_some());
    check("phone: 25 songs gone at once, so it asks before they are deleted there", on_page("phone-delete").is_some() && here().len() >= all - 2, format!("{} of {all} there, {:?}", here().len(), last()));
    shot("phone-held");
    press(on_page("phone-gone"));
    wait_for(3000, || app.window.visible_dialog().is_some());
    pump(300);
    let listed = app.window.visible_dialog().map(|d| (d.title().to_string(), crate::a11y::text_of(d.upcast_ref()).contains("Zz pretend phone/copy 00")));
    check("phone: and shows which", listed == Some(("25 songs gone".into(), true)), format!("{listed:?}"));
    shot("phone-gone");
    if let Some(d) = app.window.visible_dialog() {
        d.close();
    }
    pump(300);
    press(on_page("phone-delete"));
    let done = synced();
    check("phone: after a yes they go there too", done && here().len() == all - 25 && on_page("phone-delete").is_none(), format!("{} of {}", here().len(), all - 25));

    // It isn't there any more, by hand and by itself.
    let at = door.address();
    drop(door);
    pump(200);
    press(on_page("phone-sync"));
    synced();
    check("phone: gone from the network, the page says so and takes an address", on_page("phone-address").is_some(), format!("{:?} at {at}", app.phone.trouble()));
    shot("phone-away");
    let door = Listener::open(phone.clone(), "127.0.0.1:0".parse().unwrap(), Patience::default(), |_| {}).unwrap();
    press(on_page("phone-address"));
    wait_for(3000, || in_dialog("phone-typed").is_some_and(|w| w.is_mapped()));
    if let Some(e) = in_dialog("phone-typed").and_downcast::<gtk::Entry>() {
        e.set_text(&door.address().to_string());
    }
    let pressed = answer("Connect");
    let done = synced();
    check("phone: a typed address is used", pressed && done && app.phone.trouble().is_none() && on_page("phone-address").is_none(), format!("{:?}", app.phone.trouble()));

    press(on_page("phone-unpair"));
    let pressed = answer("Unpair");
    let offered = wait_for(8000, || on_page("phone-pair").is_some());
    check("phone: unpaired here and there, its songs stay", pressed && offered && phone.computer().is_ok_and(|c| c.is_none()) && here().len() == all - 25, format!("{pressed} {offered}, {} songs", here().len()));
    drop(door);
    let _ = std::fs::remove_dir_all(&own);
    crate::pages::set_tab(0);
    app.go(Route::Home);
}
