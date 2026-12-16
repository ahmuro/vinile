//! Insights (its own page, in tabs): the collection at a glance and its shape, listening
//! habits, audio quality (with albums of mixed quality), things to tidy up, and replaced files.
//! Every offender opens its album with the track selected.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;

use vinile_library::insights::{ByAlbum, Hygiene, Insights, Mix, MixedAlbum, Share};
use vinile_library::replace::{How, Replacement, Suggestion};

use crate::app::{App, Page};
use crate::chart::Columns;
use crate::nav::Route;
use crate::pages::settings::{body, group};
use crate::widgets::{cover, fmt_count, fmt_duration, label, plural};

/// Rows shown before "Show more".
const PAGE: usize = 25;

thread_local! {
    /// The last result: (library snapshot it was made from, when, result).
    static CACHE: RefCell<Option<(u64, Instant, Rc<Insights>)>> = const { RefCell::new(None) };
    /// Lists left open (and how far shown), so coming back from an album finds them as they were.
    static OPEN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static SHOWN: RefCell<std::collections::HashMap<String, usize>> = RefCell::new(Default::default());
    static MIX_FILTER: Cell<Option<Mix>> = const { Cell::new(None) };
    /// The tab shown (or shown last).
    static TAB: Cell<usize> = const { Cell::new(COLLECTION) };
}

pub const COLLECTION: usize = 0;
pub const LISTENING: usize = 1;
pub const QUALITY: usize = 2;
pub const TIDY: usize = 3;
pub const REPLACED: usize = 4;
const TABS: [&str; 5] = ["Collection", "Listening", "Quality", "Tidying up", "Replaced files"];

/// Open Insights on this tab next time.
pub fn set_tab(i: usize) {
    TAB.with(|t| t.set(i.min(TABS.len() - 1)));
}

/// Checks: computing takes this much longer (ms), as on a slow or busy computer.
static SLOW_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn simulate_slow(ms: u64) {
    SLOW_MS.store(ms, std::sync::atomic::Ordering::Relaxed);
}

/// Insights as of now (`done` gets it): from the cache when the library hasn't changed in the
/// last minute. Otherwise computed again: right here when Insights was shown before (it takes
/// a few dozen ms), so a page rebuilt after an answer or a change has its full height when its
/// scroll position comes back, instead of starting short and landing at the top or the end;
/// off the main thread the first time (it starts at the top anyway, with a spinner).
fn get(app: &Rc<App>, done: impl FnOnce(Rc<Insights>) + 'static) {
    let snap = app.store_gen();
    let (cached, shown_before) = CACHE.with(|c| {
        let c = c.borrow();
        (c.as_ref().filter(|(g, at, _)| *g == snap && at.elapsed() < Duration::from_secs(60)).map(|x| x.2.clone()), c.is_some())
    });
    if let Some(i) = cached {
        done(i);
        return;
    }
    if shown_before {
        let t = Instant::now();
        match app.lib.reader().and_then(|c| vinile_library::insights::compute(&c)) {
            Ok(i) => {
                tracing::debug!("insights computed in {} ms", t.elapsed().as_millis());
                let i = Rc::new(i);
                CACHE.with(|c| *c.borrow_mut() = Some((snap, Instant::now(), i.clone())));
                done(i);
                return;
            }
            Err(e) => tracing::error!("insights: {e:#}"),
        }
    }
    let (tx, rx) = crossbeam_channel::bounded(1);
    let lib = app.lib.clone();
    let spawned = std::thread::Builder::new().name("vinile-insights".into()).spawn(move || {
        // Checks: a slow or busy computer.
        let ms = SLOW_MS.load(std::sync::atomic::Ordering::Relaxed);
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
        let t = Instant::now();
        let r = lib.reader().and_then(|c| vinile_library::insights::compute(&c));
        tracing::debug!("insights computed in {} ms (on a worker)", t.elapsed().as_millis());
        let _ = tx.send(r.map_err(|e| format!("{e:#}")));
    });
    if spawned.is_err() {
        return;
    }
    let mut done = Some(done);
    glib::timeout_add_local(Duration::from_millis(30), move || match rx.try_recv() {
        Ok(Ok(i)) => {
            let i = Rc::new(i);
            CACHE.with(|c| *c.borrow_mut() = Some((snap, Instant::now(), i.clone())));
            if let Some(f) = done.take() {
                f(i);
            }
            glib::ControlFlow::Break
        }
        Ok(Err(e)) => {
            tracing::error!("insights: {e}");
            glib::ControlFlow::Break
        }
        Err(crossbeam_channel::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(_) => glib::ControlFlow::Break,
    });
}

pub fn build(app: &Rc<App>) -> Page {
    crate::pages::tabbed::build(
        app,
        crate::pages::tabbed::Spec {
            route: Route::Insights,
            title: "Insights",
            meta: "What your collection holds, how you listen, and what could use a look. Vinile never changes your files.",
            tabs: &TABS,
            current: TAB.with(Cell::get),
        },
        |i| TAB.with(|t| t.set(i)),
        tab,
    )
}

/// A tab's contents: a spinner the first time, while the numbers are worked out.
fn tab(app: &Rc<App>, bar: &Rc<crate::pages::tabbed::TabBar>, which: usize) -> gtk::Widget {
    let b = body();
    let wait = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let spinner = adw::Spinner::new();
    wait.append(&spinner);
    wait.append(&label("Looking through your library…", "dim-label"));
    b.append(&wait);
    let (a, bw, tabs) = (Rc::downgrade(app), b.downgrade(), Rc::downgrade(bar));
    get(app, move |i| {
        // Files waiting for a look show on their tab's name, whichever tab is open.
        if let Some(tabs) = tabs.upgrade() {
            let n = i.replace_suggestions.len();
            tabs.set_label(REPLACED, &if n > 0 { format!("{} · {n}", TABS[REPLACED]) } else { TABS[REPLACED].to_string() });
        }
        let (Some(app), Some(b)) = (a.upgrade(), bw.upgrade()) else { return };
        b.remove(&wait);
        fill(&app, &b, &i, which);
    });
    b.upcast()
}

/// Go to Insights with a list open (`"suggested"`, `"vanished"`, `"duplicates"`…), on its tab.
pub fn open(app: &Rc<App>, section: &str) {
    open_section(section);
    set_tab(match section {
        "suggested" | "replaced" => REPLACED,
        _ if section.starts_with("mixed") => QUALITY,
        _ => TIDY,
    });
    if app.route() == Route::Insights {
        app.refresh();
    } else {
        app.go(Route::Insights);
    }
}

/// Compute again next time (something changed that the library snapshot doesn't show). The
/// old result is kept only to know Insights was shown before.
pub fn forget() {
    CACHE.with(|c| {
        if let Some(x) = c.borrow_mut().as_mut() {
            x.0 = u64::MAX;
        }
    });
}

/// Open a section's list when Insights shows next ("vanished", "suggested", …).
pub fn open_section(key: &str) {
    OPEN.with(|o| o.borrow_mut().insert(key.into()));
}

fn fill(app: &Rc<App>, b: &gtk::Box, i: &Insights, which: usize) {
    match which {
        LISTENING => b.append(&listening(app, i)),
        QUALITY => {
            b.append(&quality(app, i));
            b.append(&mixed(app, i));
        }
        TIDY => b.append(&hygiene(app, i)),
        REPLACED => b.append(&replaced(app, i)),
        _ => {
            b.append(&overview(i));
            b.append(&shape(app, i));
        }
    }
}

// ------------------------------------------------------------------------------- formatting

/// 680798 s → "7d 21h 06m 38s"
fn dhms(ms: i64) -> String {
    let s = ms / 1000;
    let (d, h, m, s) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    if d > 0 { format!("{d}d {h}h {m:02}m {s:02}s") } else { format!("{h}h {m:02}m {s:02}s") }
}

/// Bytes as "27.6 GB" / "812 MB".
fn size(bytes: i64) -> String {
    let b = bytes as f64;
    if b >= 1e9 { format!("{:.1} GB", b / 1e9) } else { format!("{:.0} MB", b / 1e6) }
}

fn percent(part: i64, whole: i64) -> String {
    if whole <= 0 {
        return "0%".into();
    }
    let p = part as f64 * 100.0 / whole as f64;
    if p > 0.0 && p < 1.0 { "<1%".into() } else { format!("{p:.0}%") }
}

// ------------------------------------------------------------------------------- navigation

/// Open a track's album with the track selected (Tracks when it has no album).
fn open_track(app: &Rc<App>, track_id: i64) {
    let (t, album) = {
        let s = app.store();
        let Some(&t) = s.track_ix.get(&track_id) else { return };
        (t, s.tracks[t].album.map(|a| s.albums[a].id))
    };
    app.go(album.map(Route::Album).unwrap_or(Route::Tracks));
    app.reveal_and_select(t);
}

fn activatable(row: &adw::ActionRow, f: impl Fn() + 'static) {
    row.set_activatable(true);
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row.connect_activated(move |_| f());
}

/// A row for an album: cover, title, artist and a note; opens it at `track` (else its first).
fn album_row(app: &Rc<App>, album_id: i64, note: &str, track: Option<i64>) -> adw::ActionRow {
    album_row_with(app, album_id, note, track, None)
}

/// …with `extra` shown before the chevron.
fn album_row_with(app: &Rc<App>, album_id: i64, note: &str, track: Option<i64>, extra: Option<&gtk::Widget>) -> adw::ActionRow {
    let s = app.store();
    let row = adw::ActionRow::new();
    let Some(&a) = s.album_ix.get(&album_id) else {
        row.set_title("Unknown album");
        return row;
    };
    let al = &s.albums[a];
    row.set_title(&glib::markup_escape_text(&al.title));
    let sub = if note.is_empty() { al.artist.clone() } else { format!("{} · {note}", al.artist) };
    row.set_subtitle(&glib::markup_escape_text(&sub));
    row.add_prefix(&cover(al.art.as_ref(), 40, ""));
    if let Some(x) = extra {
        row.add_suffix(x);
    }
    let first = track.or_else(|| al.tracks.first().map(|&t| s.tracks[t].id));
    let w = Rc::downgrade(app);
    activatable(&row, move || {
        if let (Some(app), Some(t)) = (w.upgrade(), first) {
            open_track(&app, t);
        }
    });
    row
}

fn track_row(app: &Rc<App>, track_id: i64, note: &str) -> adw::ActionRow {
    let s = app.store();
    let row = adw::ActionRow::new();
    let Some(&t) = s.track_ix.get(&track_id) else {
        row.set_title("Unknown track");
        return row;
    };
    let tr = &s.tracks[t];
    row.set_title(&glib::markup_escape_text(&tr.title));
    let mut sub = tr.artist.clone();
    if !tr.album_title.is_empty() {
        sub.push_str(&format!(" · {}", tr.album_title));
    }
    if !note.is_empty() {
        sub.push_str(&format!(" · {note}"));
    }
    row.set_subtitle(&glib::markup_escape_text(&sub));
    row.add_prefix(&cover(tr.art.as_ref(), 40, ""));
    let w = Rc::downgrade(app);
    activatable(&row, move || {
        if let Some(app) = w.upgrade() {
            open_track(&app, track_id);
        }
    });
    row
}

/// Append `make(i)` for items `from..to` to a list, then a "Show more" row while some are left.
fn paged(key: String, list: gtk::ListBox, n: usize, make: Rc<dyn Fn(usize) -> gtk::Widget>) {
    fn more(key: String, list: gtk::ListBox, from: usize, n: usize, make: Rc<dyn Fn(usize) -> gtk::Widget>) {
        let to = (from + PAGE).max(SHOWN.with(|s| s.borrow().get(&key).copied().unwrap_or(0))).min(n);
        for i in from..to {
            list.append(&make(i));
        }
        SHOWN.with(|s| s.borrow_mut().insert(key.clone(), to));
        if to < n {
            let row = adw::ButtonRow::new();
            row.set_title(&format!("Show {} more", fmt_count((n - to).min(PAGE))));
            let l = list.clone();
            row.connect_activated(move |r| {
                l.remove(r);
                more(key.clone(), l.clone(), to, n, make.clone());
            });
            list.append(&row);
        }
    }
    more(key, list, 0, n, make);
}

fn boxed_list() -> gtk::ListBox {
    let l = gtk::ListBox::new();
    l.add_css_class("boxed-list");
    l.set_selection_mode(gtk::SelectionMode::None);
    l
}

// ------------------------------------------------------------------------------- overview

fn tile(value: &str, what: &str) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    b.add_css_class("sn-itile");
    let v = label(value, "sn-itile-num");
    v.set_halign(gtk::Align::Start);
    let w = label(what, "sn-itile-label");
    w.set_halign(gtk::Align::Start);
    b.append(&v);
    b.append(&w);
    b.upcast()
}

fn overview(i: &Insights) -> gtk::Widget {
    let g = group("Your collection", None);
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_homogeneous(true);
    flow.set_min_children_per_line(2);
    flow.set_max_children_per_line(4);
    flow.set_column_spacing(8);
    flow.set_row_spacing(8);
    let b = &i.basic;
    for (v, w) in [
        (fmt_count(b.tracks as usize), "Tracks"),
        (fmt_count(b.albums as usize), "Albums"),
        (fmt_count(b.artists as usize), "Artists"),
        (fmt_count(b.album_artists as usize), "Album artists"),
        (fmt_count(b.playlists as usize), "Playlists"),
        (dhms(b.duration_ms), "Total time"),
        (size(b.size), "On disk"),
        (fmt_count(i.listening.plays as usize), "Plays"),
    ] {
        let t = tile(&v, w);
        flow.insert(&t, -1);
        if let Some(c) = t.parent() {
            c.set_focusable(false);
        }
    }
    g.add(&flow);
    g.upcast()
}

// ------------------------------------------------------------------------------- quality

/// One labelled bar: name, a meter at `fraction`, and the numbers.
fn meter_row(name: &str, fraction: f64, value: &str) -> gtk::Widget {
    let r = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    r.add_css_class("sn-meter-row");
    let n = label(name, "sn-meter-name");
    n.set_xalign(0.0);
    n.set_width_chars(16);
    n.set_max_width_chars(16);
    n.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let bar = gtk::LevelBar::for_interval(0.0, 1.0);
    bar.set_mode(gtk::LevelBarMode::Continuous);
    bar.set_value(fraction.clamp(0.0, 1.0));
    bar.add_css_class("sn-meter");
    bar.remove_offset_value(Some("low"));
    bar.remove_offset_value(Some("high"));
    bar.remove_offset_value(Some("full"));
    bar.set_hexpand(true);
    bar.set_valign(gtk::Align::Center);
    let v = label(value, "sn-meter-value");
    v.set_xalign(1.0);
    v.set_width_chars(20);
    r.append(&n);
    r.append(&bar);
    r.append(&v);
    r.upcast()
}

fn shares_block(title: &str, shares: &[Share], total: i64) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.add_css_class("sn-ishares");
    let h = label(title, "sn-isub");
    h.set_halign(gtk::Align::Start);
    b.append(&h);
    if shares.is_empty() {
        b.append(&label("None", "dim-label"));
    }
    for s in shares {
        let value = format!("{} · {}", fmt_count(s.tracks as usize), size(s.bytes));
        b.append(&meter_row(&s.label, s.tracks as f64 / total.max(1) as f64, &value));
    }
    b.upcast()
}

fn quality(_app: &Rc<App>, i: &Insights) -> gtk::Widget {
    let q = &i.quality;
    let g = group("Audio quality", Some("The bars show the lossless part; the rest is lossy."));
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.add_css_class("sn-icard");
    let (n, bytes) = (q.lossless.tracks + q.lossy.tracks, q.lossless.bytes + q.lossy.bytes);
    b.append(&meter_row(
        "By tracks",
        q.lossless.tracks as f64 / n.max(1) as f64,
        &format!("{} lossless · {} lossy", percent(q.lossless.tracks, n), percent(q.lossy.tracks, n)),
    ));
    b.append(&meter_row(
        "By size",
        q.lossless.bytes as f64 / bytes.max(1) as f64,
        &format!("{} lossless · {} lossy", percent(q.lossless.bytes, bytes), percent(q.lossy.bytes, bytes)),
    ));
    g.add(&b);
    let grid = gtk::Grid::new();
    grid.set_column_spacing(32);
    grid.set_row_spacing(20);
    grid.set_column_homogeneous(true);
    grid.add_css_class("sn-icard");
    grid.attach(&shares_block("Formats", &q.codecs, n), 0, 0, 1, 1);
    grid.attach(&shares_block("Sample rates", &q.sample_rates, n), 1, 0, 1, 1);
    grid.attach(&shares_block("Bitrates (lossy)", &q.bitrates, q.lossy.tracks), 0, 1, 1, 1);
    grid.attach(&shares_block("Bit depths (lossless)", &q.bit_depths, q.lossless.tracks), 1, 1, 1, 1);
    g.add(&grid);
    g.upcast()
}

fn mix_name(k: Mix) -> &'static str {
    match k {
        Mix::LosslessAndLossy => "Lossless with lossy",
        Mix::Bitrates => "Different bitrates",
        Mix::Formats => "Different formats",
    }
}

fn mixed_row(app: &Rc<App>, m: &MixedAlbum) -> gtk::Widget {
    let row = mixed_row_inner(app, m);
    row.set_widget_name(&format!("mixed-{}", m.album));
    row
}

fn mixed_row_inner(app: &Rc<App>, m: &MixedAlbum) -> gtk::Widget {
    // The sources as chips: the main one first, the odd ones out marked.
    let chips = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    chips.set_valign(gtk::Align::Center);
    for (x, s) in m.sources.iter().enumerate() {
        let c = label(&format!("{} ×{}", s.label, s.tracks.len()), "sn-qchip");
        if x > 0 {
            c.add_css_class("odd");
        }
        c.set_tooltip_text(Some(if x == 0 { "Most of the album" } else { "Probably from another source" }));
        chips.append(&c);
    }
    album_row_with(app, m.album, mix_name(m.kind), m.odd.first().copied(), Some(chips.upcast_ref())).upcast()
}

fn mixed(app: &Rc<App>, i: &Insights) -> gtk::Widget {
    let all = &i.quality.mixed_albums;
    let g = group(
        "Albums of mixed quality",
        Some("Albums whose tracks seem to come from different sources: an old MP3, a single bought online, the CD later. The first chip is most of the album; the marked ones are the odd tracks out, which open first. Worst mixes first."),
    );
    if all.is_empty() {
        g.add(&ok_row("Every album is of one quality"));
        return g.upcast();
    }
    let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    chips.add_css_class("sn-ichips");
    let list = boxed_list();
    let current = MIX_FILTER.with(Cell::get);
    let show: Rc<dyn Fn(Option<Mix>)> = {
        let (a, l, items) = (Rc::downgrade(app), list.clone(), Rc::new(all.clone()));
        Rc::new(move |f: Option<Mix>| {
            let Some(app) = a.upgrade() else { return };
            while let Some(c) = l.first_child() {
                l.remove(&c);
            }
            MIX_FILTER.with(|m| m.set(f));
            let picked: Vec<MixedAlbum> = items.iter().filter(|m| f.is_none_or(|k| m.kind == k)).cloned().collect();
            let n = picked.len();
            let w = Rc::downgrade(&app);
            paged(format!("mixed:{f:?}"), l.clone(), n, Rc::new(move |x| match w.upgrade() {
                Some(app) => mixed_row(&app, &picked[x]),
                None => gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast(),
            }));
        })
    };
    let mut first: Option<gtk::ToggleButton> = None;
    let kinds = [None, Some(Mix::LosslessAndLossy), Some(Mix::Bitrates), Some(Mix::Formats)];
    for k in kinds {
        let n = all.iter().filter(|m| k.is_none_or(|x| m.kind == x)).count();
        if n == 0 && k.is_some() {
            continue;
        }
        let name = k.map(mix_name).unwrap_or("All");
        let b = gtk::ToggleButton::with_label(&format!("{name} · {}", fmt_count(n)));
        b.add_css_class("sn-chip-btn");
        match &first {
            Some(f) => b.set_group(Some(f)),
            None => first = Some(b.clone()),
        }
        b.set_active(k == current);
        let s = show.clone();
        b.connect_toggled(move |b| {
            if b.is_active() {
                s(k);
            }
        });
        chips.append(&b);
    }
    g.add(&chips);
    g.add(&list);
    show(current);
    g.upcast()
}

// ------------------------------------------------------------------------------- hygiene

fn ok_row(text: &str) -> adw::ActionRow {
    let r = adw::ActionRow::new();
    r.set_title(text);
    let i = gtk::Image::from_icon_name("object-select-symbolic");
    i.add_css_class("sn-toast-ok");
    r.add_prefix(&i);
    r
}

/// An expandable check: its rows are made when first opened.
fn check(key: &str, title: &str, count: usize, summary: &str, rows: impl Fn(&gtk::ListBox) + 'static) -> gtk::Widget {
    if count == 0 {
        let r = ok_row(title);
        r.set_subtitle("None");
        return r.upcast();
    }
    let e = adw::ExpanderRow::new();
    e.set_title(title);
    e.set_subtitle(summary);
    let n = label(&fmt_count(count), "sn-icount");
    e.add_suffix(&n);
    let inner = boxed_list();
    inner.add_css_class("sn-inner-list");
    let holder = gtk::ListBoxRow::new();
    holder.set_activatable(false);
    holder.set_child(Some(&inner));
    e.add_row(&holder);
    let made = Cell::new(false);
    let key = key.to_string();
    let open = OPEN.with(|o| o.borrow().contains(&key));
    let fill = move |e: &adw::ExpanderRow| {
        OPEN.with(|o| {
            let mut o = o.borrow_mut();
            if e.is_expanded() { o.insert(key.clone()) } else { o.remove(&key) }
        });
        if e.is_expanded() && !made.replace(true) {
            rows(&inner);
        }
    };
    e.connect_expanded_notify(fill);
    e.set_expanded(open);
    e.upcast()
}

/// A check over tracks grouped by album.
fn album_check(app: &Rc<App>, key: &str, title: &str, groups: &[ByAlbum]) -> gtk::Widget {
    let n = Hygiene::count(groups);
    let albums = groups.iter().filter(|g| g.album.is_some()).count();
    let summary = format!("{} on {}", plural(n, "track", "tracks"), plural(albums, "album", "albums"));
    let (a, groups, key2) = (Rc::downgrade(app), Rc::new(groups.to_vec()), key.to_string());
    check(key, title, n, &summary, move |list| {
        let Some(app) = a.upgrade() else { return };
        let total = |g: &ByAlbum| {
            let s = app.store();
            g.album.and_then(|id| s.album_ix.get(&id)).map(|&x| s.albums[x].tracks.len()).unwrap_or(0)
        };
        // Tracks without an album are listed one by one.
        let mut items: Vec<(Option<i64>, i64, String)> = Vec::new();
        for g in groups.iter() {
            match g.album {
                Some(id) => {
                    let of = total(g);
                    let note = if of > 0 && g.tracks.len() < of { format!("{} of {of} tracks", g.tracks.len()) } else { "all tracks".into() };
                    items.push((Some(id), g.tracks[0], note));
                }
                None => items.extend(g.tracks.iter().map(|&t| (None, t, String::new()))),
            }
        }
        let w = Rc::downgrade(&app);
        paged(key2.clone(), list.clone(), items.len(), Rc::new(move |x| {
            let Some(app) = w.upgrade() else { return gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast() };
            let (album, t, note) = &items[x];
            match album {
                Some(id) => album_row(&app, *id, note, Some(*t)).upcast(),
                None => track_row(&app, *t, "no album").upcast(),
            }
        }));
    })
}

/// Probable duplicates, each group with Dismiss (checked: it stays hidden until another copy
/// turns up), and the dismissed ones counted with Show Again.
fn duplicates(app: &Rc<App>, groups: &[Vec<i64>], dismissed: usize) -> gtk::Widget {
    let title = "Probable duplicates";
    let n = groups.len();
    if n == 0 {
        let r = ok_row(title);
        if dismissed > 0 {
            r.set_subtitle(&format!("None left · {} dismissed", plural(dismissed, "group", "groups")));
            r.add_suffix(&show_again(app));
        } else {
            r.set_subtitle("None");
        }
        return r.upcast();
    }
    let summary = format!("{}: the same audio, or the same artist and title within 2 s", plural(n, "group", "groups"));
    let (a, v) = (Rc::downgrade(app), Rc::new(groups.to_vec()));
    check("duplicates", title, n, &summary, move |list| {
        let Some(app) = a.upgrade() else { return };
        if dismissed > 0 {
            let r = adw::ActionRow::new();
            r.set_title(&format!("{} you dismissed", plural(dismissed, "group", "groups")));
            r.set_subtitle("Hidden while no other copy turns up");
            r.add_suffix(&show_again(&app));
            list.append(&r);
        }
        let (w, v) = (Rc::downgrade(&app), v.clone());
        paged("duplicates".into(), list.clone(), v.len(), Rc::new(move |x| {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
            if let Some(app) = w.upgrade() {
                let l = boxed_list();
                l.add_css_class("sn-dup-group");
                let s = app.store();
                for &t in &v[x] {
                    let note = s.track_ix.get(&t).map(|&i| format!("{} · {}", fmt_duration(s.tracks[i].duration), s.tracks[i].short_quality())).unwrap_or_default();
                    l.append(&track_row(&app, t, &note));
                }
                drop(s);
                b.append(&l);
                let d = crate::pages::settings::button("Dismiss", "flat");
                d.add_css_class("sn-dup-dismiss");
                d.set_halign(gtk::Align::End);
                d.set_widget_name(&format!("dup-dismiss-{}", v[x][0]));
                d.set_tooltip_text(Some("You checked these: hide them from this list. They show again if another copy turns up."));
                let (w, group) = (w.clone(), v[x].clone());
                d.connect_clicked(move |_| {
                    if let Some(app) = w.upgrade() {
                        dismiss(&app, &group);
                    }
                });
                b.append(&d);
            }
            b.upcast()
        }));
    })
}

fn dismiss(app: &Rc<App>, group: &[i64]) {
    match app.lib.dismiss_duplicates(group) {
        Ok(added) => {
            forget();
            app.refresh();
            app.toast_undo("Dismissed from Probable duplicates", move |app| {
                if let Err(e) = app.lib.undismiss_duplicates(&added) {
                    app.toast(&format!("Could not undo: {e}"));
                }
                forget();
                refresh_if_shown(app);
            });
        }
        Err(e) => app.toast(&format!("Could not save that: {e}")),
    }
}

fn show_again(app: &Rc<App>) -> gtk::Button {
    let b = crate::pages::settings::button("Show Again", "flat");
    b.set_widget_name("dup-show-again");
    b.set_tooltip_text(Some("List the dismissed groups again"));
    let w = Rc::downgrade(app);
    b.connect_clicked(move |_| {
        let Some(app) = w.upgrade() else { return };
        match app.lib.clear_duplicate_dismissals() {
            Ok(rows) => {
                forget();
                app.refresh();
                app.toast_undo("Dismissed duplicates show again", move |app| {
                    if let Err(e) = app.lib.restore_duplicate_dismissals(&rows) {
                        app.toast(&format!("Could not undo: {e}"));
                    }
                    forget();
                    refresh_if_shown(app);
                });
            }
            Err(e) => app.toast(&format!("Could not save that: {e}")),
        }
    });
    b
}

/// Rebuild Insights in place if it is on screen (an Undo may come from another page).
fn refresh_if_shown(app: &Rc<App>) {
    if app.route() == Route::Insights {
        app.refresh();
    }
}

fn hygiene(app: &Rc<App>, i: &Insights) -> gtk::Widget {
    let h = &i.hygiene;
    let g = group("Tidying up", Some("Tags to fix in your tagger, and things that went missing. Vinile never changes your files."));
    g.add(&album_check(app, "no_track_no", "Missing track numbers", &h.no_track_no));
    g.add(&album_check(app, "no_year", "Missing year", &h.no_year));
    g.add(&album_check(app, "no_genre", "Missing genre", &h.no_genre));
    g.add(&album_check(app, "no_artwork", "Missing artwork", &h.no_artwork));
    g.add(&album_check(app, "no_mbid", "No MusicBrainz IDs", &h.no_mbid));
    {
        let (a, v) = (Rc::downgrade(app), Rc::new(h.no_album.clone()));
        let n = v.len();
        g.add(&check("no_album", "No album", n, &plural(n, "track", "tracks"), move |list| {
            let Some(app) = a.upgrade() else { return };
            let (w, v) = (Rc::downgrade(&app), v.clone());
            paged("no_album".into(), list.clone(), v.len(), Rc::new(move |x| match w.upgrade() {
                Some(app) => track_row(&app, v[x], "").upcast(),
                None => gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast(),
            }));
        }));
    }
    {
        let (a, v) = (Rc::downgrade(app), Rc::new(h.low_res_covers.clone()));
        let n = v.len();
        g.add(&check("low_res", &format!("Small covers (under {} px)", vinile_library::insights::SMALL_COVER), n, &plural(n, "album", "albums"), move |list| {
            let Some(app) = a.upgrade() else { return };
            let (w, v) = (Rc::downgrade(&app), v.clone());
            paged("low_res".into(), list.clone(), v.len(), Rc::new(move |x| match w.upgrade() {
                Some(app) => album_row(&app, v[x].album, &format!("{} × {} px", v[x].width, v[x].height), Some(v[x].track)).upcast(),
                None => gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast(),
            }));
        }));
    }
    {
        let (a, v) = (Rc::downgrade(app), Rc::new(h.mixed_years.clone()));
        let n = v.len();
        g.add(&check("mixed_years", "Albums with more than one year", n, &plural(n, "album", "albums"), move |list| {
            let Some(app) = a.upgrade() else { return };
            let (w, v) = (Rc::downgrade(&app), v.clone());
            paged("mixed_years".into(), list.clone(), v.len(), Rc::new(move |x| {
                let Some(app) = w.upgrade() else { return gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast() };
                let m = &v[x];
                let years = m.years.iter().map(|(y, t)| format!("{y} ×{}", t.len())).collect::<Vec<_>>().join(", ");
                // Open at a track with the less common year.
                let odd = m.years.get(1).and_then(|(_, t)| t.first().copied());
                album_row(&app, m.album, &years, odd).upcast()
            }));
        }));
    }
    {
        let (a, v) = (Rc::downgrade(app), Rc::new(h.split_albums.clone()));
        let n = v.len();
        g.add(&check(
            "split",
            "Albums split in two",
            n,
            "One folder, one album title, but the album artist or compilation tag differs between tracks",
            move |list| {
                let Some(app) = a.upgrade() else { return };
                for s in v.iter() {
                    for &al in &s.albums {
                        list.append(&album_row(&app, al, &s.folder, None));
                    }
                }
            },
        ));
    }
    g.add(&duplicates(app, &h.duplicates, h.duplicates_dismissed));
    {
        let (a, v) = (Rc::downgrade(app), Rc::new(h.vanished.clone()));
        let n = v.len();
        let summary = "Kept with their plays and likes, in case they come back. Replaced one with a new version? Say which file.";
        g.add(&check("vanished", "Files that went missing", n, summary, move |list| {
            let (w, v) = (a.clone(), v.clone());
            paged("vanished".into(), list.clone(), v.len(), Rc::new(move |x| {
                let x = &v[x];
                let r = adw::ActionRow::new();
                r.set_title(&glib::markup_escape_text(&format!("{} — {}", x.title, x.artist)));
                r.set_subtitle(&glib::markup_escape_text(&format!(
                    "{} · {} · missing since {}",
                    x.path,
                    crate::replacements::gone_summary(x),
                    crate::widgets::fmt_when(x.since * 1000)
                )));
                let b = crate::pages::settings::button("Replaced by…", "flat");
                b.set_widget_name(&format!("replaced-by-{}", x.track));
                b.set_tooltip_text(Some("Pick the new file of this song: it carries on with its plays, like and playlist spots"));
                let (w, g) = (w.clone(), x.clone());
                b.connect_clicked(move |_| {
                    if let Some(app) = w.upgrade() {
                        crate::replacements::pick_new_file(&app, g.clone());
                    }
                });
                r.add_suffix(&b);
                r.upcast()
            }));
        }));
    }
    {
        let (a, v) = (Rc::downgrade(app), Rc::new(h.broken_entries.clone()));
        let n = v.len();
        g.add(&check("broken", "Playlist entries without a file", n, &plural(n, "entry", "entries"), move |list| {
            let Some(app) = a.upgrade() else { return };
            let s = app.store();
            for e in v.iter() {
                let r = adw::ActionRow::new();
                let pl = s.playlist_ix.get(&e.playlist).map(|&p| s.playlists[p].title.clone()).unwrap_or_default();
                r.set_title(&glib::markup_escape_text(&e.location));
                r.set_subtitle(&glib::markup_escape_text(&format!("{pl} · entry {}", e.position + 1)));
                let (w, id) = (Rc::downgrade(&app), e.playlist);
                activatable(&r, move || {
                    if let Some(app) = w.upgrade() {
                        app.go(Route::Playlist(id));
                    }
                });
                list.append(&r);
            }
        }));
    }
    g.upcast()
}

// ------------------------------------------------------------------------------- replaced files

fn how_text(h: How) -> &'static str {
    match h {
        How::Auto => "found by Vinile",
        How::Confirmed => "you confirmed it",
        How::Manual => "picked by you",
    }
}

/// A missing track and the files that may be its new version, with "Same song" and
/// "Not the same" on each.
fn suggestion_block(app: &Rc<App>, sg: &Suggestion) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let l = boxed_list();
    l.add_css_class("sn-dup-group");
    let g = &sg.gone;
    let head = adw::ActionRow::new();
    head.set_title(&glib::markup_escape_text(&format!("{} — {}", g.title, g.artist)));
    head.set_subtitle(&glib::markup_escape_text(&format!("Gone: {} · {}", g.path, crate::replacements::gone_summary(g))));
    let icon = gtk::Image::from_icon_name("action-unavailable-symbolic");
    icon.add_css_class("dim-label");
    icon.set_pixel_size(24);
    icon.set_size_request(40, 40);
    head.add_prefix(&icon);
    l.append(&head);
    let s = app.store();
    for &c in &sg.candidates {
        let Some(&t) = s.track_ix.get(&c) else { continue };
        let tr = &s.tracks[t];
        let r = adw::ActionRow::new();
        r.set_title(&glib::markup_escape_text(&format!("{} — {}", tr.title, tr.artist)));
        let off = tr.duration - g.duration_ms as f64 / 1000.0;
        let off = if off.abs() < 0.5 { String::new() } else { format!(" ({:+.0} s)", off) };
        let mut sub = format!("New: {} · {} · {}{off}", tr.rel, tr.short_quality(), fmt_duration(tr.duration));
        if !tr.album_title.is_empty() {
            sub.push_str(&format!(" · {}", tr.album_title));
        }
        r.set_subtitle(&glib::markup_escape_text(&sub));
        r.add_prefix(&cover(tr.art.as_ref(), 40, ""));
        let no = crate::pages::settings::button("Not the same", "flat");
        no.set_widget_name(&format!("notsame-{}-{c}", g.track));
        let yes = crate::pages::settings::button("Same song", "suggested-action");
        yes.set_widget_name(&format!("same-{}-{c}", g.track));
        yes.set_tooltip_text(Some("This file carries on as the track: its plays, like and playlist spots stay"));
        let (w, m) = (Rc::downgrade(app), g.track);
        no.connect_clicked(move |_| {
            if let Some(app) = w.upgrade() {
                crate::replacements::reject(&app, m, c);
            }
        });
        let w = Rc::downgrade(app);
        yes.connect_clicked(move |b| {
            b.set_sensitive(false);
            if let Some(app) = w.upgrade() {
                crate::replacements::take_over(&app, m, c, How::Confirmed);
            }
        });
        r.add_suffix(&no);
        r.add_suffix(&yes);
        l.append(&r);
    }
    b.append(&l);
    b.upcast()
}

fn replacement_row(app: &Rc<App>, rep: &Replacement) -> gtk::Widget {
    let s = app.store();
    let r = adw::ActionRow::new();
    let (title, art) = match s.track_ix.get(&rep.track_id) {
        Some(&t) => (format!("{} — {}", s.tracks[t].title, s.tracks[t].artist), s.tracks[t].art.clone()),
        None => (rep.new_path.clone(), None),
    };
    r.set_title(&glib::markup_escape_text(&title));
    let mut sub = format!("{} → {} · {} · {}", rep.old_format, rep.new_format, how_text(rep.how), crate::widgets::fmt_when(rep.at));
    if !rep.playlists.is_empty() {
        sub.push_str(&format!(" · {} updated", plural(rep.playlists.len(), "playlist", "playlists")));
    }
    r.set_subtitle(&glib::markup_escape_text(&sub));
    r.set_tooltip_text(Some(&format!("Was {}\nNow {}", rep.old_path, rep.new_path)));
    r.add_prefix(&cover(art.as_ref(), 40, ""));
    let undo = crate::pages::settings::button("Undo", "flat");
    undo.set_widget_name(&format!("undo-{}", rep.id));
    undo.set_tooltip_text(Some("The new file becomes a track of its own again; the history stays with the old one"));
    let (w, rep2) = (Rc::downgrade(app), rep.clone());
    undo.connect_clicked(move |b| {
        b.set_sensitive(false);
        if let Some(app) = w.upgrade() {
            crate::replacements::undo(&app, vec![rep2.clone()]);
        }
    });
    r.add_suffix(&undo);
    let (w, t) = (Rc::downgrade(app), rep.track_id);
    activatable(&r, move || {
        if let Some(app) = w.upgrade() {
            open_track(&app, t);
        }
    });
    r.upcast()
}

fn replaced(app: &Rc<App>, i: &Insights) -> gtk::Widget {
    let g = group(
        "Replaced files",
        Some("When a file goes and a new version of the same song arrives (say a FLAC for an old MP3), the track carries on with the new file: its plays, likes and playlist spots stay. Sure matches happen on their own and you get a note; the others wait here."),
    );
    let (a, v) = (Rc::downgrade(app), Rc::new(i.replace_suggestions.clone()));
    let n = v.len();
    g.add(&check("suggested", "Possible new versions", n, "Files that went missing, and new files that may be the same song", move |list| {
        let (w, v) = (a.clone(), v.clone());
        paged("suggested".into(), list.clone(), v.len(), Rc::new(move |x| match w.upgrade() {
            Some(app) => suggestion_block(&app, &v[x]),
            None => gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast(),
        }));
    }));
    let (a, v) = (Rc::downgrade(app), Rc::new(i.replaced.clone()));
    let n = v.len();
    g.add(&check("replaced", "Recently replaced", n, "Undo one if it wasn't the same song", move |list| {
        let (w, v) = (a.clone(), v.clone());
        paged("replaced".into(), list.clone(), v.len(), Rc::new(move |x| match w.upgrade() {
            Some(app) => replacement_row(&app, &v[x]),
            None => gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast(),
        }));
    }));
    g.upcast()
}

// ------------------------------------------------------------------------------- shape

fn chart_block(title: &str, note: &str, chart: &impl IsA<gtk::Widget>) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.add_css_class("sn-icard");
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let t = label(title, "sn-isub");
    t.set_halign(gtk::Align::Start);
    t.set_hexpand(true);
    head.append(&t);
    if !note.is_empty() {
        head.append(&label(note, "sn-inote"));
    }
    b.append(&head);
    b.append(chart);
    b.upcast()
}

fn decade_name(d: i32) -> String {
    format!("{d}s")
}

fn shape(app: &Rc<App>, i: &Insights) -> gtk::Widget {
    let s = &i.shape;
    let g = group("The shape of your collection", None);
    // Albums per release year, every year from the first to the last.
    if let (Some(&(first, _)), Some(&(last, _))) = (s.years.first(), s.years.last()) {
        let by: std::collections::HashMap<i32, i64> = s.years.iter().cloned().collect();
        let years: Vec<i32> = (first..=last).collect();
        let step = if years.len() > 40 { 10 } else { 5 };
        let values = years.iter().map(|y| by.get(y).copied().unwrap_or(0) as f64).collect();
        let labels = years.iter().enumerate().filter(|(_, y)| *y % step == 0).map(|(x, y)| (x, y.to_string())).collect();
        let tips = years.iter().map(|y| format!("{y} · {}", plural(by.get(y).copied().unwrap_or(0) as usize, "album", "albums"))).collect();
        let peak = s.years.iter().max_by_key(|(_, n)| *n).map(|(y, n)| format!("Most in {y}: {}", plural(*n as usize, "album", "albums"))).unwrap_or_default();
        g.add(&chart_block("Albums by release year", &peak, &Columns::new(values, labels, tips, 110)));
    }
    // Owned vs played per decade, as shares on one scale.
    if !s.decades.is_empty() {
        let owned: i64 = s.decades.iter().map(|d| d.owned).sum();
        let plays: i64 = s.decades.iter().map(|d| d.plays).sum();
        let o: Vec<f64> = s.decades.iter().map(|d| d.owned as f64 / owned.max(1) as f64).collect();
        let p: Vec<f64> = s.decades.iter().map(|d| d.plays as f64 / plays.max(1) as f64).collect();
        let max = o.iter().chain(p.iter()).cloned().fold(0.0, f64::max);
        let labels: Vec<(usize, String)> = s.decades.iter().enumerate().map(|(x, d)| (x, decade_name(d.decade))).collect();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        b.append(&label_left("What you own", "sn-inote"));
        b.append(&Columns::new(o, Vec::new(), s.decades.iter().map(|d| format!("{} · {} ({} of your tracks)", decade_name(d.decade), plural(d.owned as usize, "track", "tracks"), percent(d.owned, owned))).collect(), 56).with_max(max));
        b.append(&label_left("What you play", "sn-inote"));
        b.append(&Columns::new(p, labels, s.decades.iter().map(|d| format!("{} · {} ({} of your plays)", decade_name(d.decade), plural(d.plays as usize, "play", "plays"), percent(d.plays, plays))).collect(), 56).with_max(max));
        g.add(&chart_block("Owned and played by decade", "Shares of each, on one scale", &b));
        let with_len: Vec<&vinile_library::insights::Decade> = s.decades.iter().filter(|d| d.album_avg_ms > 0).collect();
        if !with_len.is_empty() {
            let values = with_len.iter().map(|d| d.album_avg_ms as f64).collect();
            let labels = with_len.iter().enumerate().map(|(x, d)| (x, decade_name(d.decade))).collect();
            let tips = with_len.iter().map(|d| format!("{} · {} on average", decade_name(d.decade), crate::widgets::fmt_total(d.album_avg_ms as f64 / 1000.0))).collect();
            g.add(&chart_block("Average album length by decade", "", &Columns::new(values, labels, tips, 80)));
        }
    }
    // The long tail of artists.
    let total: i64 = s.artist_sizes.iter().sum();
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.add_css_class("sn-icard");
    b.append(&label_left("Artists by how many tracks you have", "sn-isub"));
    for (x, name) in ["1 track", "2–4 tracks", "5–9 tracks", "10 or more"].iter().enumerate() {
        let n = s.artist_sizes[x];
        b.append(&meter_row(name, n as f64 / total.max(1) as f64, &format!("{} · {}", plural(n as usize, "artist", "artists"), percent(n, total))));
    }
    if !s.big_artists.is_empty() {
        let flow = adw::WrapBox::new();
        flow.set_child_spacing(6);
        flow.set_line_spacing(6);
        flow.add_css_class("sn-iartists");
        let st = app.store();
        for &(a, n) in &s.big_artists {
            let Some(&x) = st.artist_ix.get(&a) else { continue };
            let btn = gtk::Button::with_label(&format!("{} · {n}", st.artists[x].name));
            btn.add_css_class("sn-chip-btn");
            let w = Rc::downgrade(app);
            btn.connect_clicked(move |_| {
                if let Some(app) = w.upgrade() {
                    app.go(Route::Artist(a));
                }
            });
            flow.append(&btn);
        }
        b.append(&flow);
    }
    g.add(&b);
    // Extremes.
    let ext = boxed_list();
    if let Some((al, ms)) = s.longest_album {
        ext.append(&album_row(app, al, &format!("longest album · {}", crate::widgets::fmt_total(ms as f64 / 1000.0)), None));
    }
    let st = app.store();
    let dur = |t: i64| st.track_ix.get(&t).map(|&i| fmt_duration(st.tracks[i].duration)).unwrap_or_default();
    for &t in &s.longest {
        ext.append(&track_row(app, t, &format!("longest · {}", dur(t))));
    }
    for &t in &s.shortest {
        ext.append(&track_row(app, t, &format!("shortest · {}", dur(t))));
    }
    let e = adw::ExpanderRow::new();
    e.set_title("Longest and shortest");
    e.set_subtitle("The longest album, and the five longest and shortest tracks");
    let holder = gtk::ListBoxRow::new();
    holder.set_activatable(false);
    ext.add_css_class("sn-inner-list");
    holder.set_child(Some(&ext));
    e.add_row(&holder);
    let key = "extremes".to_string();
    e.set_expanded(OPEN.with(|o| o.borrow().contains(&key)));
    e.connect_expanded_notify(move |e| {
        OPEN.with(|o| {
            let mut o = o.borrow_mut();
            if e.is_expanded() { o.insert(key.clone()) } else { o.remove(&key) }
        });
    });
    let l = boxed_list();
    l.append(&e);
    g.add(&l);
    g.upcast()
}

fn label_left(text: &str, class: &str) -> gtk::Label {
    let l = label(text, class);
    l.set_halign(gtk::Align::Start);
    l
}

// ------------------------------------------------------------------------------- listening

fn listening(app: &Rc<App>, i: &Insights) -> gtk::Widget {
    let l = &i.listening;
    let skip = match l.skip_rate() {
        Some(r) => format!(
            "Skip rate {:.1}% ({} of {} played in Vinile)",
            r * 100.0,
            fmt_count(l.skips as usize),
            fmt_count(l.events as usize)
        ),
        None => "No skips counted yet".into(),
    };
    let g = group("Listening", Some(&format!("{} counted · {skip}. Imported history counts as plays, not for skips.", plural(l.plays as usize, "play", "plays"))));
    if l.plays > 0 {
        let hours = l.by_hour.iter().map(|&n| n as f64).collect();
        let labels = [0, 6, 12, 18, 23].iter().map(|&h| (h, format!("{h:02}"))).collect();
        let tips = l.by_hour.iter().enumerate().map(|(h, &n)| format!("{h:02}:00–{:02}:00 · {}", (h + 1) % 24, plural(n as usize, "play", "plays"))).collect();
        let peak = l.by_hour.iter().enumerate().max_by_key(|(_, n)| **n).map(|(h, _)| format!("Most around {h:02}:00")).unwrap_or_default();
        g.add(&chart_block("By hour", &peak, &Columns::new(hours, labels, tips, 80)));
        let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        let days = l.by_weekday.iter().map(|&n| n as f64).collect();
        let labels = names.iter().enumerate().map(|(x, d)| (x, d.to_string())).collect();
        let tips = l.by_weekday.iter().enumerate().map(|(x, &n)| format!("{} · {}", names[x], plural(n as usize, "play", "plays"))).collect();
        g.add(&chart_block("By weekday", "", &Columns::new(days, labels, tips, 64)));
    }
    let grid = gtk::Grid::new();
    grid.set_column_spacing(24);
    grid.set_column_homogeneous(true);
    for (x, (title, top)) in [("Top artists, last 30 days", &l.top_30d), ("Top artists, all time", &l.top_all)].into_iter().enumerate() {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
        b.append(&label_left(title, "sn-isub"));
        let list = boxed_list();
        let st = app.store();
        if top.is_empty() {
            list.append(&ok_row_plain("Nothing played yet"));
        }
        for (n, &(a, plays)) in top.iter().enumerate() {
            let Some(&ai) = st.artist_ix.get(&a) else { continue };
            let r = adw::ActionRow::new();
            r.set_title(&glib::markup_escape_text(&st.artists[ai].name));
            r.add_prefix(&label(&format!("{}", n + 1), "sn-irank"));
            r.add_suffix(&label(&plural(plays as usize, "play", "plays"), "sn-inote"));
            let w = Rc::downgrade(app);
            activatable(&r, move || {
                if let Some(app) = w.upgrade() {
                    app.go(Route::Artist(a));
                }
            });
            list.append(&r);
        }
        b.append(&list);
        grid.attach(&b, x as i32, 0, 1, 1);
    }
    g.add(&grid);
    g.upcast()
}

fn ok_row_plain(text: &str) -> adw::ActionRow {
    let r = adw::ActionRow::new();
    r.set_title(text);
    r
}
