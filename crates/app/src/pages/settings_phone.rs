//! Settings → Phone: pairing a phone, what to copy to it, and how the syncs go.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gio, glib};

use vinile_sync::computer::{Choice, Device, Last};
use vinile_sync::files::KEEP_FREE;
use vinile_sync::progress::{Now, Stage};
use vinile_sync::{Invitation, Selection};

use crate::app::App;
use crate::pages::settings::{body, button, glib_escape, group, switch_row};
use crate::phone::{self, CodeNews, View, bytes};
use crate::widgets::{fmt_count, fmt_when, label, plural};

fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    let r = adw::ActionRow::new();
    r.set_title(&glib_escape(title));
    r.set_subtitle(&glib_escape(subtitle));
    r
}

/// Something that needs a look.
fn warning(title: &str, subtitle: &str) -> adw::ActionRow {
    let r = row(title, subtitle);
    r.add_css_class("sn-error-row");
    r
}

fn named(b: gtk::Button, name: &str) -> gtk::Button {
    b.set_widget_name(name);
    b
}

fn on_click(app: &Rc<App>, b: &impl IsA<gtk::Button>, f: impl Fn(&Rc<App>) + 'static) {
    let a = Rc::downgrade(app);
    b.as_ref().connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            f(&app);
        }
    });
}

fn action(app: &Rc<App>, title: &str, name: &str, f: impl Fn(&Rc<App>) + 'static) -> adw::ButtonRow {
    let r = adw::ButtonRow::new();
    r.set_title(title);
    r.set_widget_name(name);
    let a = Rc::downgrade(app);
    r.connect_activated(move |_| {
        if let Some(app) = a.upgrade() {
            f(&app);
        }
    });
    r
}

pub fn phone_tab(app: &Rc<App>) -> gtk::Widget {
    let b = body();
    // What is shown is what was known a moment ago: if it isn't so any more, this comes again.
    phone::refresh(app);
    let Some(v) = app.phone.view() else { return b.upcast() };
    let Some(p) = &v.phone else {
        let g = group(
            "Phone",
            Some("Vinile for Android plays this library on your phone, also while the computer is off. What you play, like and change there comes back here the next time both are on the same network."),
        );
        let add = action(app, "Pair a phone…", "phone-pair", pair_dialog);
        add.set_start_icon_name(Some("phone-symbolic"));
        g.add(&add);
        b.append(&g);
        return b.upcast();
    };
    b.append(&syncing(app, &v, p));
    if !v.no_key {
        b.append(&music(app, &v, p));
    }
    let g = adw::PreferencesGroup::new();
    let un = action(app, "Unpair this phone…", "phone-unpair", unpair_dialog);
    un.add_css_class("destructive-action");
    g.add(&un);
    b.append(&g);
    b.upcast()
}

// -------------------------------------------------------------------------- the syncs

fn last_text(l: &Last) -> String {
    let when = fmt_when(l.at);
    let did = phone::summary(l);
    match &l.broke {
        Some(_) if did == "Nothing new." => format!("{when}, not finished"),
        Some(_) => format!("{when}, not finished. {did}"),
        None if l.held.is_some() && !l.came.any() => format!("{when}, not finished"),
        None if l.held.is_some() => format!("{when}, not finished. {did}"),
        None => format!("{when}. {did}"),
    }
}

fn syncing(app: &Rc<App>, v: &View, p: &Device) -> adw::PreferencesGroup {
    let day = glib::DateTime::from_unix_local(p.paired_at / 1000).ok().and_then(|d| d.format("%-d %B %Y").ok()).unwrap_or_default();
    let g = group(&glib_escape(&p.name), Some(&format!("Paired on {day}. Only these two devices can read what goes between them.")));
    if v.no_key {
        let r = warning(
            "The key this phone knows your computer by isn't there",
            "It is kept in the system keyring, which may be locked. If it is gone for good, unpair the phone and pair it again.",
        );
        r.set_subtitle_lines(0);
        let again = button("Try again", "");
        on_click(app, &again, phone::refresh);
        r.add_suffix(&again);
        g.add(&r);
        return g;
    }
    let under_way = app.phone.syncing();
    let now = named(button(if under_way.is_some() { "Stop" } else { "Sync now" }, "flat"), "phone-sync");
    let a = Rc::downgrade(app);
    now.connect_clicked(move |b| {
        let Some(app) = a.upgrade() else { return };
        match app.phone.syncing() {
            Some(p) => {
                p.stop();
                b.set_sensitive(false);
            }
            None => phone::sync_now(&app, None, None),
        }
    });
    g.set_header_suffix(Some(&now));

    if let Some(t) = app.phone.trouble().filter(|_| under_way.is_none()) {
        let r = warning("The last try didn't work", &t.text);
        r.set_subtitle_lines(0);
        if t.away {
            let b = named(button("Enter its address…", "flat"), "phone-address");
            on_click(app, &b, |app| address_dialog(app, |app, at| phone::sync_now(app, Some(at), None)));
            r.add_suffix(&b);
        }
        g.add(&r);
    }
    if let Some(gone) = v.held.as_ref().filter(|_| under_way.is_none()) {
        let keeps = "Nothing is copied or deleted there until you decide; what you did on the phone came in all the same.";
        if gone.folder {
            let r = warning("Your music folder is empty or not there", &format!("The phone keeps its songs. {}", keeps.replace("until you decide", "until it is back")));
            r.set_subtitle_lines(0);
            g.add(&r);
        } else {
            let r = warning(&format!("{} gone from your music folder", plural(gone.songs, "song is", "songs are")), &format!("The phone still has them. {keeps}"));
            r.set_subtitle_lines(0);
            let show = named(button("Show them…", "flat"), "phone-gone");
            on_click(app, &show, gone_dialog);
            r.add_suffix(&show);
            let delete = named(button("Delete them there too", ""), "phone-delete");
            let songs = gone.songs;
            on_click(app, &delete, move |app| phone::sync_now(app, None, Some(songs)));
            r.add_suffix(&delete);
            g.add(&r);
        }
    }
    if let Some(progress) = under_way {
        g.add(&progress_row(progress));
    } else {
        match &p.last {
            None => g.add(&row("Not synced yet", "Choose below what to copy, then start with Sync now. The first time can take a while.")),
            Some(l) => {
                let r = row("Last sync", &last_text(l));
                r.set_widget_name("phone-last");
                r.set_subtitle_lines(0);
                g.add(&r);
                problems(l).iter().for_each(|r| g.add(r));
            }
        }
    }
    let a = Rc::downgrade(app);
    g.add(&switch_row("Sync by itself", "When you open Vinile on the phone, and a few times a day on Wi-Fi", app.settings.borrow().phone_auto_sync, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().phone_auto_sync = on;
            app.save_settings();
        }
    }));
    g
}

/// What of the last sync couldn't be done.
fn problems(l: &Last) -> Vec<adw::ActionRow> {
    let mut out = Vec::new();
    if let Some((need, free)) = l.files.no_space {
        let text = format!("The new songs need {} (1 GB stays free), and there are {}. Nothing was copied: choose less below.", bytes(need), bytes(free));
        out.push(warning("Not enough room on the phone", &text));
    }
    if let Some((song, why)) = l.files.failed.first() {
        out.push(warning(&format!("{} couldn't be copied", plural(l.files.failed.len(), "song", "songs")), &format!("{song}: {why}")));
    }
    if !l.problems.is_empty() {
        let title = format!("{} from the phone couldn't be written yet", plural(l.problems.len(), "playlist change", "playlist changes"));
        out.push(warning(&title, &format!("{}. It is tried again at each sync.", l.problems[0].trim_end_matches('.'))));
    }
    out.iter().for_each(|r| r.set_subtitle_lines(0));
    out
}

/// What is going on, how far it is (`None`: can't be told), and that in numbers.
fn progress_text(n: &Now) -> (String, Option<f64>, String) {
    match n.stage {
        Stage::Connecting => ("Looking for the phone…".into(), None, String::new()),
        Stage::Changes => ("Taking in what you did on the phone…".into(), None, String::new()),
        Stage::Library => ("Sending the library…".into(), None, String::new()),
        Stage::Copying if n.of_songs == 0 => ("Sending covers and pictures…".into(), None, String::new()),
        Stage::Copying => (
            format!("Copying songs: {} of {}", fmt_count(n.songs.min(n.of_songs)), fmt_count(n.of_songs)),
            Some(n.bytes as f64 / n.of_bytes.max(1) as f64),
            format!("{} of {}", bytes(n.bytes.min(n.of_bytes)), bytes(n.of_bytes)),
        ),
    }
}

/// A label, and one in numbers at its end.
fn line(text: &str, end: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let left = gtk::Label::new(Some(text));
    left.set_hexpand(true);
    left.set_xalign(0.0);
    let right = label(end, "sn-meter-value");
    line.append(&left);
    line.append(&right);
    (line, left, right)
}

fn roomy_row(children: &[&gtk::Widget]) -> adw::PreferencesRow {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.set_margin_top(14);
    b.set_margin_bottom(14);
    b.set_margin_start(12);
    b.set_margin_end(12);
    children.iter().for_each(|c| b.append(*c));
    let r = adw::PreferencesRow::new();
    r.set_activatable(false);
    r.set_child(Some(&b));
    r
}

fn progress_row(p: std::sync::Arc<vinile_sync::Progress>) -> adw::PreferencesRow {
    let (line, left, right) = line("", "");
    left.set_widget_name("phone-progress");
    let bar = gtk::ProgressBar::new();
    crate::a11y::name(&bar, "Sync");
    let note = label("You can use both devices meanwhile. If the connection breaks, it goes on from here the next time.", "sn-inote");
    note.set_xalign(0.0);
    note.set_wrap(true);
    let r = roomy_row(&[line.upcast_ref(), bar.upcast_ref(), note.upcast_ref()]);
    let show = move |bar: &gtk::ProgressBar, left: &gtk::Label, right: &gtk::Label| {
        let (text, part, numbers) = if p.is_stopped() { ("Stopping…".into(), None, String::new()) } else { progress_text(&p.now()) };
        if left.text() != text {
            left.set_text(&text);
        }
        right.set_text(&numbers);
        match part {
            Some(f) => bar.set_fraction(f.clamp(0.0, 1.0)),
            None => bar.pulse(),
        }
    };
    show(&bar, &left, &right);
    let (bar, left, right) = (bar.downgrade(), left.downgrade(), right.downgrade());
    glib::timeout_add_local(Duration::from_millis(200), move || match (bar.upgrade(), left.upgrade(), right.upgrade()) {
        // (A page that was replaced isn't in a window any more.)
        (Some(bar), Some(left), Some(right)) if bar.root().is_some() || !bar.is_mapped() && bar.parent().is_some() => {
            show(&bar, &left, &right);
            glib::ControlFlow::Continue
        }
        _ => glib::ControlFlow::Break,
    });
    r
}

fn gone_dialog(app: &Rc<App>) {
    let songs = phone::gone(app);
    let d = adw::Dialog::new();
    d.set_title(&format!("{} gone", plural(songs.len(), "song", "songs")));
    d.set_content_width(560);
    d.set_content_height(560);
    let items: Vec<Item> = songs.into_iter().map(|s| Item { key: s.path.clone(), title: s.title, note: format!("{} · {}", s.artist, s.path), find: String::new() }).collect();
    let list = list_view(items, |r, item| {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
        b.append(&ellipsized(&item.title, ""));
        b.append(&ellipsized(&item.note, "sn-inote"));
        r.set_child(Some(&b));
    });
    let note = label("The phone still has these. If they come back to your music folder, for instance when its drive is there again, the next sync goes on as usual.", "sn-pick-note");
    note.set_wrap(true);
    note.set_xalign(0.0);
    d.set_child(Some(&page(&[note.upcast_ref(), list.0.upcast_ref()])));
    d.present(Some(&app.window));
}

fn unpair_dialog(app: &Rc<App>) {
    let Some(p) = app.phone.view().and_then(|v| v.phone) else { return };
    let d = adw::AlertDialog::new(
        Some(&format!("Unpair {}?", p.name)),
        Some("The music stays on the phone, and what came back from it stays here. They go on where they were if you pair them again."),
    );
    d.add_responses(&[("cancel", "Cancel"), ("unpair", "Unpair")]);
    d.set_response_appearance("unpair", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let a = Rc::downgrade(app);
    d.connect_response(Some("unpair"), move |_, _| {
        if let Some(app) = a.upgrade() {
            phone::unpair(&app);
        }
    });
    d.present(Some(&app.window));
}

// -------------------------------------------------------------------------- the music

/// The music chosen, next to the room there is: text, room left, how full, and whether it fits.
fn room_text(v: &View, room: Option<u64>) -> (String, String, Option<f64>, bool) {
    let (songs, size) = v.size;
    let left = format!("{} for {}", bytes(size), plural(songs, "song", "songs"));
    match room {
        None => (left, String::new(), None, true),
        Some(room) => {
            let fits = size + KEEP_FREE <= room || size == 0;
            let right = if fits { format!("{} left free on the phone", bytes(room - size.min(room))) } else { format!("{} too much for the phone", bytes(size + KEEP_FREE - room)) };
            (left, right, Some(size as f64 / room.max(1) as f64), fits)
        }
    }
}

const KINDS: [(&str, &str); 3] = [("Playlists", "phone-playlists"), ("Artists", "phone-artists"), ("Albums", "phone-albums")];

fn keys(s: &Selection, kind: usize) -> &Vec<String> {
    [&s.playlists, &s.artists, &s.albums][kind]
}

/// "4 of 13: Road trip, Gym, Sunday morning and 1 more"
fn chosen_text(list: &[Choice], keys: &[String]) -> String {
    let names: Vec<&str> = list.iter().filter(|c| keys.contains(&c.key)).map(|c| c.name.as_str()).collect();
    match names.len() {
        0 => "None".into(),
        n if n <= 4 => format!("{n} of {}: {}", fmt_count(list.len()), names.join(", ")),
        n => format!("{} of {}: {} and {} more", fmt_count(n), fmt_count(list.len()), names[..3].join(", "), fmt_count(n - 3)),
    }
}

fn music(app: &Rc<App>, v: &View, p: &Device) -> adw::PreferencesGroup {
    let g = group("Music on the phone", Some("Changes here go with the next sync. What you leave out is deleted from the phone, never from this computer."));
    let (left, right, full, fits) = room_text(v, p.room);
    let (line, l, end) = line(&left, &right);
    l.set_widget_name("phone-size");
    if !fits {
        end.add_css_class("sn-warn");
    }
    let bar = gtk::LevelBar::for_interval(0.0, 1.0);
    bar.add_css_class("sn-meter");
    crate::a11y::name(&bar, "Room on the phone");
    bar.set_value(full.unwrap_or(0.0).clamp(0.0, 1.0));
    bar.set_visible(full.is_some());
    g.add(&roomy_row(&[line.upcast_ref(), bar.upcast_ref()]));

    let a = Rc::downgrade(app);
    let all = switch_row("The whole library", "All your songs, and new ones as you add them", v.chosen.everything, move |on| {
        if let Some(app) = a.upgrade() {
            phone::choose(&app, |s| s.everything = on);
        }
    });
    all.set_widget_name("phone-all");
    g.add(&all);
    if v.chosen.everything {
        return g;
    }
    let a = Rc::downgrade(app);
    let store = app.store();
    let liked = (0..store.tracks.len()).filter(|t| store.liked(*t)).count();
    g.add(&switch_row("Liked songs", &plural(liked, "song", "songs"), v.chosen.liked, move |on| {
        if let Some(app) = a.upgrade() {
            phone::choose(&app, |s| s.liked = on);
        }
    }));
    for (kind, (title, name)) in KINDS.iter().enumerate() {
        let r = row(title, &chosen_text(&v.lists[kind], keys(&v.chosen, kind)));
        let b = named(button("Choose…", "flat"), name);
        crate::a11y::name(&b, &format!("Choose {}…", title.to_lowercase()));
        on_click(app, &b, move |app| choose_dialog(app, kind));
        r.add_suffix(&b);
        r.set_activatable_widget(Some(&b));
        g.add(&r);
    }
    g
}

// -------------------------------------------------------------------------- long lists

#[derive(Debug, Clone)]
struct Item {
    key: String,
    title: String,
    note: String,
    /// To look for: in small letters, without accents.
    find: String,
}

fn ellipsized(text: &str, class: &str) -> gtk::Label {
    let l = crate::widgets::ellipsized(text, class);
    l.set_xalign(0.0);
    l
}

/// A list that stays quick with thousands of rows. `fill` makes the row of an item.
fn list_view(items: Vec<Item>, fill: impl Fn(&gtk::ListItem, &Item) + 'static) -> (gtk::ScrolledWindow, gtk::CustomFilter, Rc<RefCell<String>>) {
    let store: gio::ListStore = items.into_iter().map(glib::BoxedAnyObject::new).collect();
    let query: Rc<RefCell<String>> = Rc::default();
    let q = query.clone();
    let filter = gtk::CustomFilter::new(move |o| {
        let q = q.borrow();
        let Some(o) = o.downcast_ref::<glib::BoxedAnyObject>() else { return false };
        q.split_whitespace().all(|w| o.borrow::<Item>().find.contains(w))
    });
    let shown = gtk::FilterListModel::new(Some(store), Some(filter.clone()));
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_bind(move |_, r| {
        if let Some(r) = r.downcast_ref::<gtk::ListItem>()
            && let Some(o) = r.item().and_downcast::<glib::BoxedAnyObject>()
        {
            r.set_activatable(false);
            fill(r, &o.borrow::<Item>());
        }
    });
    factory.connect_unbind(|_, r| {
        if let Some(r) = r.downcast_ref::<gtk::ListItem>() {
            r.set_child(None::<&gtk::Widget>);
        }
    });
    let list = gtk::ListView::new(Some(gtk::NoSelection::new(Some(shown))), Some(factory));
    list.add_css_class("sn-choose");
    let sw = gtk::ScrolledWindow::new();
    sw.set_hscrollbar_policy(gtk::PolicyType::Never);
    sw.set_vexpand(true);
    sw.set_child(Some(&list));
    (sw, filter, query)
}

fn page(children: &[&gtk::Widget]) -> adw::ToolbarView {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.add_css_class("sn-pick");
    children.iter().for_each(|c| b.append(*c));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&b));
    view
}

fn choose_dialog(app: &Rc<App>, kind: usize) {
    let Some(v) = app.phone.view() else { return };
    let title = KINDS[kind].0;
    let d = adw::Dialog::new();
    d.set_title(&format!("{title} on the phone"));
    d.set_widget_name("phone-choose");
    d.set_content_width(520);
    d.set_content_height(640);
    let chosen: Rc<RefCell<BTreeSet<String>>> = Rc::new(RefCell::new(keys(&v.chosen, kind).iter().cloned().collect()));
    let start = chosen.borrow().clone();

    let total = label("", "sn-inote");
    total.set_xalign(0.0);
    total.set_widget_name("phone-total");
    // All that would be on the phone: with the other lists, each song once.
    let count = {
        let (a, total, chosen, v) = (Rc::downgrade(app), total.clone(), chosen.clone(), v.clone());
        move || {
            let Some(app) = a.upgrade() else { return };
            let s = with(&v.chosen, kind, &chosen.borrow());
            let size = app.lib.reader().and_then(|c| s.size(&c)).unwrap_or_default();
            let (left, right, _, fits) = room_text(&View { size, ..Default::default() }, v.phone.as_ref().and_then(|p| p.room));
            let text = [format!("In all: {left}"), right].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
            total.set_text(&text);
            crate::widgets::toggle_class(&total, "sn-warn", !fits);
        }
    };
    count();

    // What is chosen already comes first.
    let mut items: Vec<(bool, Item)> = v.lists[kind]
        .iter()
        .map(|c| {
            let size = format!("{}, {}", plural(c.songs, "song", "songs"), bytes(c.bytes));
            let note = if c.by.is_empty() { size } else { format!("{} · {size}", c.by) };
            (start.contains(&c.key), Item { key: c.key.clone(), title: c.name.clone(), note, find: crate::search::fold(&format!("{} {}", c.name, c.by)) })
        })
        .collect();
    items.sort_by_key(|(on, _)| !on);
    let (c2, count) = (chosen.clone(), Rc::new(count));
    let (sw, filter, query) = list_view(items.into_iter().map(|(_, i)| i).collect(), move |r, item| {
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.append(&ellipsized(&item.title, ""));
        text.append(&ellipsized(&item.note, "sn-inote"));
        let b = gtk::CheckButton::new();
        b.set_child(Some(&text));
        b.set_active(c2.borrow().contains(&item.key));
        let (c, key, count) = (c2.clone(), item.key.clone(), count.clone());
        b.connect_toggled(move |b| {
            if b.is_active() { c.borrow_mut().insert(key.clone()) } else { c.borrow_mut().remove(&key) };
            count();
        });
        // (The check button takes the keyboard, not the row around it.)
        r.set_focusable(false);
        r.set_child(Some(&b));
    });
    let search = gtk::SearchEntry::new();
    let what = format!("Search {}", title.to_lowercase());
    search.set_placeholder_text(Some(&what));
    crate::a11y::name_field(&search, &what);
    search.connect_search_changed(move |e| {
        *query.borrow_mut() = crate::search::fold(&e.text());
        filter.changed(gtk::FilterChange::Different);
    });
    let view = page(&[search.upcast_ref(), sw.upcast_ref()]);
    let foot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    foot.add_css_class("sn-choose-foot");
    foot.append(&total);
    view.add_bottom_bar(&foot);
    d.set_child(Some(&view));
    let a = Rc::downgrade(app);
    d.connect_closed(move |_| {
        let now = chosen.borrow().clone();
        if let Some(app) = a.upgrade().filter(|_| now != start) {
            phone::choose(&app, |s| *s = with(s, kind, &now));
        }
    });
    d.present(Some(&app.window));
    search.grab_focus();
}

fn with(s: &Selection, kind: usize, keys: &BTreeSet<String>) -> Selection {
    let mut s = s.clone();
    *[&mut s.playlists, &mut s.artists, &mut s.albums][kind] = keys.iter().cloned().collect();
    s
}

// -------------------------------------------------------------------------- pairing

/// The code as a picture: dark on light whatever the theme, or some phones don't read it, and
/// with the light border it needs.
fn picture(i: &Invitation) -> anyhow::Result<gtk::DrawingArea> {
    let (wide, squares) = i.squares()?;
    let (border, side) = (4, 6);
    let size = ((wide + 2 * border) * side) as i32;
    let code = gtk::DrawingArea::new();
    code.set_content_width(size);
    code.set_content_height(size);
    code.set_halign(gtk::Align::Center);
    code.set_widget_name("phone-code");
    code.set_accessible_role(gtk::AccessibleRole::Img);
    crate::a11y::name(&code, "Pairing code");
    code.set_draw_func(move |_, cr, _, _| {
        use std::f64::consts::PI;
        let (r, s) = (10.0, size as f64);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.new_sub_path();
        for (x, y, from) in [(s - r, r, -0.5), (s - r, s - r, 0.0), (r, s - r, 0.5), (r, r, 1.0)] {
            cr.arc(x, y, r, from * PI, (from + 0.5) * PI);
        }
        cr.close_path();
        let _ = cr.fill();
        cr.set_source_rgb(0.05, 0.05, 0.06);
        for (i, _) in squares.iter().enumerate().filter(|(_, dark)| **dark) {
            cr.rectangle(((i % wide + border) * side) as f64, ((i / wide + border) * side) as f64, side as f64, side as f64);
        }
        let _ = cr.fill();
    });
    Ok(code)
}

fn minutes_left(until: Instant) -> String {
    let left = until.saturating_duration_since(Instant::now()).as_secs();
    match left {
        0..60 => "Waiting for the phone. The code works for less than a minute.".into(),
        60..120 => "Waiting for the phone. The code works for 1 more minute.".into(),
        _ => format!("Waiting for the phone. The code works for {} more minutes.", left / 60),
    }
}

pub fn pair_dialog(app: &Rc<App>) {
    let d = adw::Dialog::new();
    d.set_title("Pair a phone");
    d.set_content_width(420);
    let how = label("Open Vinile on the phone, choose “Pair with a computer”, and scan this code.", "");
    how.set_wrap(true);
    how.set_max_width_chars(38);
    how.set_justify(gtk::Justification::Center);
    // (As big as the code, so nothing jumps when it comes.)
    let slot = adw::Bin::new();
    slot.set_size_request(270, 270);
    slot.set_halign(gtk::Align::Center);
    let spinner = adw::Spinner::new();
    let wait = label("", "sn-inote");
    wait.set_wrap(true);
    wait.set_max_width_chars(42);
    wait.set_justify(gtk::Justification::Center);
    wait.set_widget_name("phone-wait");
    let waiting = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    waiting.set_halign(gtk::Align::Center);
    waiting.append(&spinner);
    waiting.append(&wait);
    let fresh = named(button("Show a new code", ""), "phone-new-code");
    fresh.set_halign(gtk::Align::Center);
    fresh.set_visible(false);
    let lost = named(button("The phone isn't found…", "flat"), "phone-lost");
    lost.set_halign(gtk::Align::Center);
    on_click(app, &lost, |app| address_dialog(app, phone::code_at));

    let b = gtk::Box::new(gtk::Orientation::Vertical, 18);
    b.set_margin_start(32);
    b.set_margin_end(32);
    b.set_margin_bottom(28);
    b.set_margin_top(6);
    b.append(&how);
    b.append(&slot);
    b.append(&waiting);
    b.append(&fresh);
    b.append(&lost);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&b));
    d.set_child(Some(&view));

    let until: Rc<RefCell<Option<Instant>>> = Rc::default();
    let say = {
        let (wait, spinner, fresh, lost) = (wait.clone(), spinner.clone(), fresh.clone(), lost.clone());
        move |text: &str, going: bool| {
            wait.set_text(text);
            spinner.set_visible(going);
            fresh.set_visible(!going);
            lost.set_visible(going);
        }
    };
    let show = {
        let (a, d, slot, until, say) = (Rc::downgrade(app), d.downgrade(), slot.clone(), until.clone(), say.clone());
        move || {
            let Some(app) = a.upgrade() else { return };
            say("Making a code…", true);
            let (d, slot, until, say) = (d.clone(), slot.clone(), until.clone(), say.clone());
            phone::show_code(&app, move |app, news| match news {
                CodeNews::Ready(i, end) => match picture(&i) {
                    Ok(p) => {
                        slot.set_child(Some(&p));
                        *until.borrow_mut() = Some(end);
                        say(&minutes_left(end), true);
                    }
                    Err(e) => say(&format!("The code can't be drawn: {e:#}"), false),
                },
                // (Once it is found, this says why it still doesn't work. It goes on trying.)
                CodeNews::Trouble(text) => say(&text, until.borrow().is_some()),
                CodeNews::Paired(name) => {
                    *until.borrow_mut() = None;
                    app.toast(&format!("Paired with {name}"));
                    if let Some(d) = d.upgrade() {
                        d.close();
                    }
                }
            });
        }
    };
    show();
    let (again, slot2, until2) = (show.clone(), slot.clone(), until.clone());
    fresh.connect_clicked(move |_| {
        slot2.set_child(None::<&gtk::Widget>);
        *until2.borrow_mut() = None;
        again();
    });
    let (w, a) = (d.downgrade(), Rc::downgrade(app));
    glib::timeout_add_local(Duration::from_secs(1), move || {
        if w.upgrade().is_none() {
            return glib::ControlFlow::Break;
        }
        let end = *until.borrow();
        if let Some(end) = end {
            if Instant::now() >= end {
                if let Some(app) = a.upgrade() {
                    phone::stop_code(&app);
                }
                *until.borrow_mut() = None;
                slot.child().inspect(|c| c.set_opacity(0.08));
                say("This code is too old.", false);
            } else if wait.text().starts_with("Waiting") {
                wait.set_text(&minutes_left(end));
            }
        }
        glib::ControlFlow::Continue
    });
    let a = Rc::downgrade(app);
    d.connect_closed(move |_| {
        if let Some(app) = a.upgrade() {
            phone::stop_code(&app);
        }
    });
    d.present(Some(&app.window));
}

/// For networks where devices don't hear each other's announcements.
fn address_dialog(app: &Rc<App>, then: impl Fn(&Rc<App>, std::net::SocketAddr) + 'static) {
    let d = adw::AlertDialog::new(
        Some("The phone's address"),
        Some("Both devices have to be on the same network, and Vinile open on the phone. If they don't find each other there, type the address that Vinile shows on the phone."),
    );
    let e = gtk::Entry::new();
    e.set_placeholder_text(Some("192.168.1.20"));
    e.set_activates_default(true);
    e.set_widget_name("phone-typed");
    crate::a11y::name(&e, "The phone's address");
    d.set_extra_child(Some(&e));
    d.add_responses(&[("cancel", "Cancel"), ("connect", "Connect")]);
    d.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
    d.set_response_enabled("connect", false);
    d.set_default_response(Some("connect"));
    d.set_close_response("cancel");
    let w = d.downgrade();
    e.connect_changed(move |e| {
        if let Some(d) = w.upgrade() {
            d.set_response_enabled("connect", phone::address(&e.text()).is_some());
        }
    });
    let (a, field) = (Rc::downgrade(app), e.clone());
    d.connect_response(Some("connect"), move |_, _| {
        if let (Some(app), Some(at)) = (a.upgrade(), phone::address(&field.text())) {
            then(&app, at);
        }
    });
    d.present(Some(&app.window));
    e.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::*;
    use vinile_sync::progress::Came;

    #[test]
    fn the_last_sync_in_words() {
        let at = glib::DateTime::now_local().unwrap().to_unix() * 1000;
        let l = Last { at, ..Default::default() };
        assert!(last_text(&l).starts_with("Today ") && last_text(&l).ends_with(". Nothing new."));
        let broke = Last { broke: Some("x".into()), ..l.clone() };
        assert!(last_text(&broke).ends_with(", not finished"));
        let broke = Last { came: Came { plays: 2, ..Default::default() }, ..broke };
        assert!(last_text(&broke).ends_with(", not finished. 2 plays came back."));
    }

    #[test]
    fn room_on_the_phone() {
        let v = |size| View { size: (2, size), ..Default::default() };
        assert_eq!(room_text(&v(9_400_000_000), None), ("9.4 GB for 2 songs".into(), String::new(), None, true));
        let (_, right, _, fits) = room_text(&v(9_400_000_000), Some(121_000_000_000));
        assert_eq!((right.as_str(), fits), ("111.6 GB left free on the phone", true));
        // 1 GB stays free.
        let (_, right, full, fits) = room_text(&v(9_400_000_000), Some(10_000_000_000));
        assert_eq!((right.as_str(), fits), ("400 MB too much for the phone", false));
        assert!(full.unwrap() < 1.0);
    }

    #[test]
    fn a_few_names_and_how_many_more() {
        let list: Vec<Choice> = (0..13).map(|i| Choice { key: i.to_string(), name: format!("L{i}"), by: String::new(), songs: 1, bytes: 1 }).collect();
        let keys = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        assert_eq!(chosen_text(&list, &[]), "None");
        assert_eq!(chosen_text(&list, &["gone".to_string()]), "None");
        assert_eq!(chosen_text(&list, &keys(4)), "4 of 13: L0, L1, L2, L3");
        assert_eq!(chosen_text(&list, &keys(6)), "6 of 13: L0, L1, L2 and 3 more");
    }
}
