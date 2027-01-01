//! A page with a title, tabs under it, and the tab's contents (Settings, Insights). Once the
//! title has scrolled away, a bar at the top keeps the title and the tabs in reach, and the
//! window can be dragged from it, as from the title. Home, Recents and Explore use the
//! bar without tabs (Recents with its filters).

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::app::{App, Page};
use crate::hero::compact_hero;
use crate::list::{Block, PageList};
use crate::nav::Route;

/// The tab buttons, in the page and in the bar (kept in step), so a tab's label can change
/// once its contents are known (say, a count of things waiting). Held by the buttons' own
/// handlers, so it holds them only weakly (no cycle: the page goes when it is closed).
pub struct TabBar {
    buttons: Vec<[glib::WeakRef<gtk::ToggleButton>; 2]>,
}

impl TabBar {
    fn pair(&self, i: usize) -> Vec<gtk::ToggleButton> {
        self.buttons.get(i).map(|p| p.iter().filter_map(|w| w.upgrade()).collect()).unwrap_or_default()
    }

    pub fn set_label(&self, i: usize, text: &str) {
        for b in self.pair(i) {
            b.set_label(text);
        }
    }
}

/// What the page is: its route, title, the line under it, its tabs and the one to show.
pub struct Spec<'a> {
    pub route: Route,
    pub title: &'a str,
    pub meta: &'a str,
    pub tabs: &'a [&'a str],
    pub current: usize,
}

/// The page. `chosen` hears which tab is picked (to remember it); `body` makes a tab's
/// contents.
pub fn build(
    app: &Rc<App>,
    spec: Spec,
    chosen: impl Fn(usize) + 'static,
    body: impl Fn(&Rc<App>, &Rc<TabBar>, usize) -> gtk::Widget + 'static,
) -> Page {
    let Spec { route, title, meta, tabs: names, current } = spec;
    let pl = PageList::new(app);
    pl.widget(compact_hero(app, title, meta, None, None));
    let rows = [chips(names), chips(names)];
    let bar = Rc::new(TabBar { buttons: (0..names.len()).map(|i| [rows[0].1[i].downgrade(), rows[1].1[i].downgrade()]).collect() });
    let shown: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let body = Rc::new(body);
    let show: Rc<dyn Fn(usize)> = {
        let (a, w, bar, shown) = (Rc::downgrade(app), Rc::downgrade(&pl), bar.clone(), shown.clone());
        Rc::new(move |i: usize| {
            let (Some(app), Some(pl)) = (a.upgrade(), w.upgrade()) else { return };
            if shown.replace(Some(i)) == Some(i) {
                return;
            }
            chosen(i);
            // Both rows show the same tab (setting the other one calls back here: nothing to do).
            for b in bar.pair(i) {
                b.set_active(true);
            }
            // Picked in the bar, far down a long tab: the new one starts at its top.
            replace_from_top(&pl, vec![Block::Widget(body(&app, &bar, i))]);
        })
    };
    for (_, buttons) in &rows {
        for (i, b) in buttons.iter().enumerate() {
            b.set_active(i == current);
            let s = show.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    s(i);
                }
            });
        }
    }
    let [(in_page, _), (in_bar, _)] = rows;
    in_page.add_css_class("sn-filterbar");
    pl.widget(in_page);
    pl.set_sticky(&sticky_bar(title, &in_bar));

    show(current);
    Page::of_list(route, pl, None)
}

/// The bar at the top once the title has scrolled away: the title and the page's buttons.
pub fn sticky_bar(title: &str, buttons: &gtk::Box) -> gtk::Widget {
    let sticky = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    sticky.add_css_class("sn-sticky");
    sticky.append(&crate::widgets::ellipsized(title, "sn-sticky-title"));
    buttons.set_valign(gtk::Align::Center);
    buttons.set_hexpand(true);
    sticky.append(buttons);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&sticky));
    handle.upcast()
}

/// Put `blocks` under the title and the buttons. Chosen in the bar, far down the page: the new
/// contents start at their top.
pub fn replace_from_top(pl: &PageList, blocks: Vec<Block>) {
    let back_to_top = pl.past_header();
    pl.replace_tail(2, blocks);
    if back_to_top {
        let adj = pl.scroller.vadjustment();
        glib::idle_add_local_once(move || adj.set_value(0.0));
    }
}

/// A row of buttons, one chosen at a time.
pub fn chips(names: &[&str]) -> (gtk::Box, Vec<gtk::ToggleButton>) {
    let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let mut buttons: Vec<gtk::ToggleButton> = Vec::new();
    for name in names {
        let b = gtk::ToggleButton::with_label(name);
        b.add_css_class("sn-chip-btn");
        if let Some(f) = buttons.first() {
            b.set_group(Some(f));
        }
        tabs.append(&b);
        buttons.push(b);
    }
    (tabs, buttons)
}
