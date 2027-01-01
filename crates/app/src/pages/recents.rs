//! Recents: your listening, day by day — what you played from, and the tracks.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use vinile_library::Library;

use crate::app::{App, Page};
use crate::cards::CardKind;
use crate::hero::{compact_hero, empty, section_title};
use crate::list::{Block, CardSection, PageList};
use crate::nav::Route;
use crate::table::Section;

use super::tabbed::{chips, replace_from_top, sticky_bar};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Kind(CardKind),
    Tracks,
}

const FILTERS: [(&str, Filter); 6] = [
    ("All", Filter::All),
    ("Albums", Filter::Kind(CardKind::Album)),
    ("Playlists", Filter::Kind(CardKind::Playlist)),
    ("Artists", Filter::Kind(CardKind::Artist)),
    ("Genres", Filter::Kind(CardKind::Genre)),
    ("Tracks", Filter::Tracks),
];

struct Day {
    title: String,
    contexts: Vec<(CardKind, usize)>,
    tracks: Vec<usize>,
}

fn days(app: &Rc<App>) -> Vec<Day> {
    let store = app.store();
    let history = app.lib.reader().ok().and_then(|c| Library::history(&c, 4000).ok()).unwrap_or_default();
    let now = gtk::glib::DateTime::now_local().ok();
    let mut out: Vec<Day> = Vec::new();
    let mut key = None;
    let (mut seen_c, mut seen_t) = (HashSet::new(), HashSet::new());
    for e in &history {
        let Ok(d) = gtk::glib::DateTime::from_unix_local(e.started_at_ms / 1000) else { continue };
        let k = (d.year(), d.day_of_year());
        if key != Some(k) {
            key = Some(k);
            seen_c.clear();
            seen_t.clear();
            let title = match &now {
                Some(n) if (n.year(), n.day_of_year()) == k => "Today".to_string(),
                Some(n) if n.add_days(-1).map(|y| (y.year(), y.day_of_year()) == k).unwrap_or(false) => "Yesterday".to_string(),
                _ => d.format("%A, %e %B %Y").map(|s| s.to_string()).unwrap_or_default(),
            };
            out.push(Day { title, contexts: Vec::new(), tracks: Vec::new() });
        }
        let day = out.last_mut().unwrap();
        let t = store.track_ix.get(&e.track_id).copied();
        if let Some(c) = super::context_card(app, &store, e.context.as_deref(), t)
            && seen_c.insert(c) {
                day.contexts.push(c);
            }
        if let Some(t) = t
            && seen_t.insert(t) {
                day.tracks.push(t);
            }
    }
    out
}

pub fn build(app: &Rc<App>) -> Page {
    let pl = PageList::new(app);
    let days = Rc::new(days(app));
    let n: usize = days.iter().map(|d| d.tracks.len()).sum();
    pl.widget(compact_hero(app, "Recents", &format!("{} played on {}", crate::widgets::plural(n, "track", "tracks"), crate::widgets::plural(days.len(), "day", "days")), None, None));
    // The filter buttons, on the page and in the bar that replaces its header (kept in step).
    let names = FILTERS.map(|(name, _)| name);
    let rows = [chips(&names), chips(&names)];
    let filter = Rc::new(Cell::new(0));
    let update = {
        let (a, w, days, filter) = (Rc::downgrade(app), Rc::downgrade(&pl), days.clone(), filter.clone());
        Rc::new(move || {
            let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
            let f = FILTERS[filter.get()].1;
            let mut blocks = Vec::new();
            for (i, d) in days.iter().enumerate().take(60) {
                let contexts: Vec<(CardKind, usize)> = d.contexts.iter().copied().filter(|(k, _)| matches!(f, Filter::All) || f == Filter::Kind(*k)).collect();
                let show_tracks = matches!(f, Filter::All | Filter::Tracks);
                if contexts.is_empty() && !show_tracks {
                    continue;
                }
                blocks.push(Block::Widget(section_title(&d.title)));
                if !contexts.is_empty() && f != Filter::Tracks {
                    blocks.push(Block::Cards(CardSection::mixed(contexts, 0)));
                }
                if show_tracks && !d.tracks.is_empty() {
                    let s = Section::from_tracks(&app, format!("recents:{i}"), &d.tracks, true);
                    s.attach(&pl);
                    blocks.push(Block::Widget(s.header.clone().upcast()));
                    blocks.push(Block::Tracks(s));
                }
            }
            if blocks.is_empty() {
                blocks.push(Block::Widget(empty(
                    "document-open-recent-symbolic",
                    "Nothing played yet",
                    "What you play shows up here, day by day.",
                )));
            }
            replace_from_top(&pl, blocks);
        })
    };
    for (k, (_, buttons)) in rows.iter().enumerate() {
        for (i, b) in buttons.iter().enumerate() {
            b.set_active(i == 0);
            let (filter, update, other) = (filter.clone(), update.clone(), rows[1 - k].1[i].downgrade());
            b.connect_toggled(move |b| {
                // (Setting the other row's button calls back here: nothing left to do.)
                if b.is_active() && filter.replace(i) != i {
                    if let Some(o) = other.upgrade() {
                        o.set_active(true);
                    }
                    update();
                }
            });
        }
    }
    let [(in_page, _), (in_bar, _)] = rows;
    in_page.add_css_class("sn-filterbar");
    pl.widget(in_page);
    pl.set_sticky(&sticky_bar("Recents", &in_bar));
    update();
    Page::of_list(Route::Recents, pl, None)
}
