//! Insights → Listening: how much, whom and what you listened to, and when, over a range picked
//! at the top (the last 30 days, the last 12 months, all time; around New Year also the year).
//! "Save a card…" makes a picture of it to share (`recap`).

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use vinile_library::listening::{Listening, Range, Stats, TopArtist, TopSong};

use super::insights::{activatable, boxed_list, chart_block, label_left, open_track, tile};
use super::settings::group;
use crate::app::App;
use crate::chart::Columns;
use crate::nav::Route;
use crate::widgets::{cover, fmt_count, fmt_total, label, plural};

thread_local! {
    /// The range shown (or shown last).
    static RANGE: Cell<Range> = const { Cell::new(Range::Days30) };
}

/// Show this range next time.
pub fn set_range(r: Range) {
    RANGE.with(|x| x.set(r));
}

pub fn range_name(r: Range) -> String {
    match r {
        Range::Days30 => "Last 30 days".into(),
        Range::Months12 => "Last 12 months".into(),
        Range::All => "All time".into(),
        Range::Year(y) => y.to_string(),
    }
}

/// Open Insights on a range of the Listening tab.
pub fn open(app: &Rc<App>, r: Range) {
    super::insights::set_tab(super::insights::LISTENING);
    set_range(r);
    if app.route() == Route::Insights {
        app.refresh();
    } else {
        app.go(Route::Insights);
    }
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The local year, month ("Jan", in English like the rest of the app) and day of a time.
fn date(ms: i64) -> Option<(i32, &'static str, i32)> {
    let d = glib::DateTime::from_unix_local(ms.div_euclid(1000)).ok()?;
    Some((d.year(), MONTHS[d.month() as usize - 1], d.day_of_month()))
}

/// The dates a range covers: "2 – 31 Dec 2026", "Mar 2026 – Mar 2027", "2026", "Since Oct 2025".
pub fn dates(l: &Listening, now_ms: i64) -> String {
    let from = match l.range {
        Range::Year(y) => return y.to_string(),
        Range::All => return l.first.and_then(date).map(|(y, m, _)| format!("Since {m} {y}")).unwrap_or_default(),
        r => r.bounds(now_ms).0,
    };
    let (Some((y1, m1, d1)), Some((y2, m2, d2))) = (date(from), date(now_ms)) else { return String::new() };
    match l.range {
        Range::Months12 if y1 == y2 => format!("{m1} – {m2} {y2}"),
        Range::Months12 => format!("{m1} {y1} – {m2} {y2}"),
        _ if y1 != y2 => format!("{d1} {m1} {y1} – {d2} {m2} {y2}"),
        _ if m1 != m2 => format!("{d1} {m1} – {d2} {m2} {y2}"),
        _ => format!("{d1} – {d2} {m2} {y2}"),
    }
}

pub fn now_ms() -> i64 {
    glib::real_time() / 1000
}

pub fn tab(app: &Rc<App>, stats: &Stats) -> gtk::Widget {
    let g = group("Listening", Some("What counts as a play: a track of at least 30 seconds, heard for half its length or 4 minutes. Copies of a song count as one."));
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    head.add_css_class("sn-ranges");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let stats = Rc::new(stats.clone());
    // A year picked around New Year isn't there any more in February.
    let current = Some(RANGE.with(Cell::get)).filter(|r| stats.get(*r).is_some()).unwrap_or(Range::Days30);

    let save = gtk::Button::with_label("Save a card…");
    save.add_css_class("sn-chip-btn");
    save.set_tooltip_text(Some("A picture of your top artists and songs to share"));
    save.set_hexpand(true);
    save.set_halign(gtk::Align::End);
    let show: Rc<dyn Fn(Range)> = {
        let (a, c, stats, save) = (Rc::downgrade(app), content.clone(), stats.clone(), save.clone());
        Rc::new(move |r| {
            let (Some(app), Some(l)) = (a.upgrade(), stats.get(r)) else { return };
            set_range(r);
            while let Some(x) = c.first_child() {
                c.remove(&x);
            }
            save.set_sensitive(l.plays > 0);
            fill(&app, &c, l);
        })
    };
    let mut first: Option<gtk::ToggleButton> = None;
    for l in &stats.0 {
        let r = l.range;
        let b = gtk::ToggleButton::with_label(&range_name(r));
        b.add_css_class("sn-chip-btn");
        match &first {
            Some(f) => b.set_group(Some(f)),
            None => first = Some(b.clone()),
        }
        b.set_active(r == current);
        let s = show.clone();
        b.connect_toggled(move |b| {
            if b.is_active() {
                s(r);
            }
        });
        head.append(&b);
    }
    let a = Rc::downgrade(app);
    save.connect_clicked(move |_| {
        if let (Some(app), Some(l)) = (a.upgrade(), stats.get(RANGE.with(Cell::get))) {
            crate::recap::open(&app, l);
        }
    });
    head.append(&save);
    g.add(&head);
    g.add(&content);
    show(current);
    g.upcast()
}

fn fill(app: &Rc<App>, c: &gtk::Box, l: &Listening) {
    if l.plays == 0 {
        let list = boxed_list();
        let r = adw::ActionRow::new();
        r.set_title(match l.range {
            Range::All => "Nothing played yet",
            _ => "Nothing played in this time",
        });
        list.append(&r);
        c.append(&list);
        return;
    }
    c.append(&numbers(l));
    let grid = gtk::Grid::new();
    grid.add_css_class("sn-listen-tops");
    grid.set_column_spacing(24);
    grid.set_column_homogeneous(true);
    grid.attach(&artists(app, l), 0, 0, 1, 1);
    grid.attach(&songs(app, l), 1, 0, 1, 1);
    c.append(&grid);
    when(c, l);
    let mut notes = vec![match l.skip_rate() {
        Some(r) => format!("Skip rate {:.1}% ({} of {} played in Vinile).", r * 100.0, fmt_count(l.skips as usize), fmt_count(l.events as usize)),
        None => "No skips counted yet.".into(),
    }];
    if l.imported > 0 {
        notes.push(format!("{} came from your imported history: each counts as the whole track in the time listened, and none as a skip.", plural(l.imported as usize, "play", "plays")));
    }
    let n = label(&notes.join(" "), "sn-inote");
    n.set_wrap(true);
    c.append(&n);
}

fn numbers(l: &Listening) -> gtk::Widget {
    let flow = gtk::FlowBox::new();
    flow.add_css_class("sn-listen-tiles");
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_homogeneous(true);
    flow.set_min_children_per_line(2);
    flow.set_max_children_per_line(4);
    flow.set_column_spacing(8);
    flow.set_row_spacing(8);
    let n = |n: i64| fmt_count(n as usize);
    let mut tiles = vec![
        (n(l.plays), "Plays".to_string()),
        (fmt_total(l.ms as f64 / 1000.0), "Time listened".into()),
        (n(l.songs), "Different songs".into()),
        (n(l.artists), "Different artists".into()),
    ];
    if let Some((g, plays)) = &l.genre {
        tiles.push((g.clone(), format!("Top genre · {}", plural(*plays as usize, "play", "plays"))));
    }
    if let Some(((y, m, d), plays)) = l.best_day.and_then(|(at, n)| Some((date(at)?, n))) {
        tiles.push((format!("{d} {m} {y}"), format!("Most active day · {}", plural(plays as usize, "play", "plays"))));
    }
    tiles.push((plural(l.streak as usize, "day", "days"), "Longest run of days".into()));
    if let Some(x) = l.new_artists {
        tiles.push((n(x), "Artists heard for the first time".into()));
    }
    for (v, w) in tiles {
        let t = tile(&v, &w);
        flow.insert(&t, -1);
        if let Some(c) = t.parent() {
            c.set_focusable(false);
        }
    }
    flow.upcast()
}

/// A row of a ranking: its place, a picture, the name and the plays.
fn row(place: usize, picture: &impl IsA<gtk::Widget>, title: &str, subtitle: &str, plays: i64) -> adw::ActionRow {
    let r = adw::ActionRow::new();
    r.set_title(&glib::markup_escape_text(title));
    r.set_title_lines(1);
    r.set_subtitle(&glib::markup_escape_text(subtitle));
    r.set_subtitle_lines(1);
    r.set_tooltip_text(Some(title));
    r.add_prefix(picture);
    r.add_prefix(&label(&place.to_string(), "sn-irank"));
    r.add_suffix(&label(&plural(plays as usize, "play", "plays"), "sn-inote"));
    r
}

fn artists(app: &Rc<App>, l: &Listening) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    // As tall as the songs' title, with its button.
    head.set_size_request(-1, 26);
    head.append(&label_left("Top artists", "sn-isub"));
    b.append(&head);
    let list = boxed_list();
    for (i, a) in l.top_artists.iter().enumerate() {
        list.append(&artist_row(app, i + 1, a));
    }
    b.append(&list);
    b.upcast()
}

fn artist_row(app: &Rc<App>, place: usize, a: &TopArtist) -> adw::ActionRow {
    app.online.want_artist(a.id);
    let (known, album_art) = {
        let s = app.store();
        let ix = s.artist_ix.get(&a.id).copied();
        (ix.is_some(), a.cover.and_then(|t| s.track_ix.get(&t).copied()).and_then(|t| s.tracks[t].art.clone()))
    };
    let picture: gtk::Widget = match app.artist_photo(a.id) {
        Some(p) => cover(Some(&p), 40, "round").upcast(),
        None => crate::hero::initials_tile(app, &a.name, album_art.as_ref(), 40),
    };
    let r = row(place, &picture, &a.name, &fmt_total(a.ms as f64 / 1000.0), a.plays);
    // (An artist whose every file is gone has no page.)
    if known {
        let (w, id) = (Rc::downgrade(app), a.id);
        activatable(&r, move || {
            if let Some(app) = w.upgrade() {
                app.go(Route::Artist(id));
            }
        });
    }
    r
}

fn songs(app: &Rc<App>, l: &Listening) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    head.set_size_request(-1, 26);
    head.append(&label_left("Top songs", "sn-isub"));
    let tracks: Vec<usize> = {
        let s = app.store();
        l.top_songs.iter().filter_map(|t| s.track_ix.get(&t.track).copied()).collect()
    };
    if !tracks.is_empty() {
        let play = gtk::Button::from_icon_name("media-playback-start-symbolic");
        play.add_css_class("sn-icon");
        play.add_css_class("sn-tops-play");
        play.set_valign(gtk::Align::Center);
        let key = match l.range {
            Range::Days30 => "30-days".into(),
            Range::Months12 => "12-months".into(),
            Range::All => "all".into(),
            Range::Year(y) => y.to_string(),
        };
        app.register_play_button(&play, &super::play_fn(app, format!("insights:{key}"), tracks), None);
        head.append(&play);
    }
    b.append(&head);
    let list = boxed_list();
    for (i, t) in l.top_songs.iter().enumerate() {
        list.append(&song_row(app, i + 1, t));
    }
    b.append(&list);
    b.upcast()
}

fn song_row(app: &Rc<App>, place: usize, t: &TopSong) -> adw::ActionRow {
    let art = {
        let s = app.store();
        s.track_ix.get(&t.track).map(|&i| s.tracks[i].art.clone())
    };
    let gone = art.is_none();
    let sub = if gone { format!("{} · its file is gone", t.artist) } else { t.artist.clone() };
    let r = row(place, &cover(art.flatten().as_ref(), 40, ""), &t.title, &sub, t.plays);
    if !gone {
        let (w, id) = (Rc::downgrade(app), t.track);
        activatable(&r, move || {
            if let Some(app) = w.upgrade() {
                open_track(&app, id);
            }
        });
    }
    r
}

/// The charts: plays by hour and by weekday.
fn when(c: &gtk::Box, l: &Listening) {
    let hours = l.by_hour.iter().map(|&n| n as f64).collect();
    let labels = [0, 6, 12, 18, 23].iter().map(|&h| (h, format!("{h:02}"))).collect();
    let tips = l.by_hour.iter().enumerate().map(|(h, &n)| format!("{h:02}:00–{:02}:00 · {}", (h + 1) % 24, plural(n as usize, "play", "plays"))).collect();
    let peak = l.by_hour.iter().enumerate().max_by_key(|(_, n)| **n).map(|(h, _)| format!("Most around {h:02}:00")).unwrap_or_default();
    c.append(&chart_block("By hour", &peak, &Columns::new(hours, labels, tips, 80)));
    let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let days = l.by_weekday.iter().map(|&n| n as f64).collect();
    let labels = names.iter().enumerate().map(|(x, d)| (x, d.to_string())).collect();
    let tips = l.by_weekday.iter().enumerate().map(|(x, &n)| format!("{} · {}", names[x], plural(n as usize, "play", "plays"))).collect();
    c.append(&chart_block("By weekday", "", &Columns::new(days, labels, tips, 64)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_says_its_dates() {
        let noon = |y, m, d| glib::DateTime::from_local(y, m, d, 12, 0, 0.0).unwrap().to_unix() * 1000;
        let of = |range, now| dates(&Listening { range, first: Some(noon(2025, 10, 31)), ..Default::default() }, now);
        assert_eq!(of(Range::Days30, noon(2026, 12, 31)), "2 – 31 Dec 2026");
        assert_eq!(of(Range::Days30, noon(2026, 12, 11)), "12 Nov – 11 Dec 2026");
        assert_eq!(of(Range::Days30, noon(2027, 1, 10)), "12 Dec 2026 – 10 Jan 2027");
        assert_eq!(of(Range::Months12, noon(2026, 12, 31)), "Jan – Dec 2026");
        assert_eq!(of(Range::Months12, noon(2027, 3, 15)), "Mar 2026 – Mar 2027");
        assert_eq!(of(Range::Year(2026), noon(2027, 1, 2)), "2026");
        assert_eq!(of(Range::All, noon(2027, 1, 2)), "Since Oct 2025");
        assert_eq!(dates(&Listening::default(), noon(2027, 1, 2)), "");
    }
}
