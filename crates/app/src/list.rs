//! The page list: every page is one virtualized `GtkListView` whose items are
//!
//! * fixed widgets (hero, filter bar, column header, section titles),
//! * track rows of a [`Section`] (recycled), and
//! * rows of cards of a [`CardSection`] (recycled; re-chunked when the width changes).
//!
//! So the hero scrolls away with the content and a list of 2,800 tracks or 1,800 albums only
//! ever creates the rows that are visible.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::app::App;
use crate::cards::{CardKind, CardRow};
use crate::table::{Section, TrackRow};

pub enum Block {
    Widget(gtk::Widget),
    Tracks(Rc<Section>),
    Cards(Rc<CardSection>),
}

pub enum Item {
    Widget(gtk::Widget),
    Row(Rc<Section>, usize),
    Cards(Rc<CardSection>, usize),
}

/// What a list item is, for the keyboard (`PageList::before_key`).
#[derive(Clone)]
enum At {
    Widget,
    Row,
    Cards(Rc<CardSection>),
}

/// Identity of a list item, to find what changed between two layouts.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Key {
    W(usize),
    R(usize, usize, u32),
    C(usize, usize, usize, i32),
}

fn key(i: &Item, width: i32) -> Key {
    match i {
        Item::Widget(w) => Key::W(w.as_ptr() as usize),
        Item::Row(s, r) => Key::R(Rc::as_ptr(s) as usize, *r, s.generation.get()),
        Item::Cards(c, r) => Key::C(Rc::as_ptr(c) as usize, *r, c.per_row.get(), width),
    }
}

pub struct CardSection {
    pub items: Vec<(CardKind, usize)>,
    /// Show at most this many (e.g. one row on an artist page), 0 = all.
    pub limit: usize,
    /// Never more than this many per row (0 = as many as fit).
    pub max_per_row: usize,
    pub per_row: Cell<usize>,
}

impl CardSection {
    pub fn new(kind: CardKind, ids: Vec<usize>, limit: usize) -> Rc<CardSection> {
        CardSection::mixed(ids.into_iter().map(|i| (kind, i)).collect(), limit)
    }
    pub fn mixed(items: Vec<(CardKind, usize)>, limit: usize) -> Rc<CardSection> {
        Rc::new(CardSection { items, limit, max_per_row: 0, per_row: Cell::new(6) })
    }
    /// A single row: as many cards as fit, the rest left out.
    pub fn one_row(kind: CardKind, ids: Vec<usize>) -> Rc<CardSection> {
        Rc::new(CardSection { items: ids.into_iter().map(|i| (kind, i)).collect(), limit: usize::MAX, max_per_row: 0, per_row: Cell::new(6) })
    }
    fn shown(&self) -> &[(CardKind, usize)] {
        let limit = if self.limit == usize::MAX { self.per_row.get() } else { self.limit };
        if limit > 0 && self.items.len() > limit { &self.items[..limit] } else { &self.items }
    }
    fn rows(&self) -> usize {
        self.shown().len().div_ceil(self.per_row.get().max(1))
    }
    pub fn chunk(&self, row: usize) -> &[(CardKind, usize)] {
        let n = self.per_row.get().max(1);
        let s = self.shown();
        let a = (row * n).min(s.len());
        &s[a..(a + n).min(s.len())]
    }
}

pub struct PageList {
    pub root: gtk::Overlay,
    pub scroller: gtk::ScrolledWindow,
    pub list: gtk::ListView,
    pub model: gio::ListStore,
    pub selection: gtk::MultiSelection,
    blocks: RefCell<Vec<Block>>,
    keys: RefCell<Vec<Key>>,
    width: Cell<i32>,
    art_pass_pending: Cell<bool>,
    /// A `keep_focus_clear` waits for the next frame.
    clear_pending: Cell<bool>,
    /// Shown at the top once the first item (the hero) has scrolled away.
    sticky: gtk::Revealer,
    /// The hero's height, as last seen on screen.
    hero_height: Cell<i32>,
}

thread_local! {
    /// The list width last seen: a new page starts with it, so its card rows are laid out for
    /// the right width from the start (not rebuilt once the page gets its size).
    static LAST_WIDTH: Cell<i32> = const { Cell::new(0) };
}

const CARD_MIN: i32 = 164;
const CARD_GAP: i32 = 18;
const SIDE_PAD: i32 = 64;

/// How far down a page with a tall hero the sticky header appears.
const STICKY_AFTER: i32 = 220;

impl PageList {
    pub fn new(app: &Rc<App>) -> Rc<PageList> {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::MultiSelection::new(Some(model.clone()));
        let factory = gtk::SignalListItemFactory::new();
        let list = gtk::ListView::new(Some(selection.clone()), Some(factory.clone()));
        list.add_css_class("sn-page");
        list.set_single_click_activate(false);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_vexpand(true);
        scroller.set_hexpand(true);
        scroller.set_child(Some(&list));
        let root = gtk::Overlay::new();
        root.set_child(Some(&scroller));
        let sticky = gtk::Revealer::new();
        sticky.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        sticky.set_transition_duration(150);
        sticky.set_valign(gtk::Align::Start);
        // Hidden, it must not catch clicks (it still covers the top of the hero, which drags
        // the window).
        sticky.set_can_target(false);
        root.add_overlay(&sticky);

        let pl = Rc::new(PageList {
            root,
            scroller,
            list,
            model,
            selection,
            blocks: RefCell::new(Vec::new()),
            keys: RefCell::new(Vec::new()),
            width: Cell::new(LAST_WIDTH.with(Cell::get)),
            art_pass_pending: Cell::new(false),
            clear_pending: Cell::new(false),
            sticky,
            hero_height: Cell::new(0),
        });

        let app_w = Rc::downgrade(app);
        let pl_w = Rc::downgrade(&pl);
        factory.connect_setup(move |_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().unwrap();
            let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
            holder.set_hexpand(true);
            li.set_child(Some(&holder));
            let _ = (&app_w, &pl_w);
        });
        let app_w = Rc::downgrade(app);
        let pl_w = Rc::downgrade(&pl);
        factory.connect_bind(move |_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().unwrap();
            let Some(obj) = li.item().and_downcast::<glib::BoxedAnyObject>() else { return };
            let holder = li.child().and_downcast::<gtk::Box>().unwrap();
            let item = obj.borrow::<Item>();
            let (Some(app), Some(pl)) = (app_w.upgrade(), pl_w.upgrade()) else { return };
            // Which item this is (to line a rebuilt page up with the old one).
            unsafe { holder.set_data("pos", li.position()) };
            match &*item {
                Item::Widget(w) => {
                    li.set_selectable(false);
                    li.set_activatable(false);
                    // Tab moves from item to item and stops at one it can't get into: an item
                    // with nothing to focus (a section title, a hint) takes the focus itself,
                    // and is read out.
                    let inside = crate::a11y::has_focusable(w);
                    li.set_focusable(!inside);
                    li.set_accessible_label(&if inside { String::new() } else { crate::a11y::text_of(w) });
                    // Its focus ring (a section title draws its own: see style.css).
                    crate::widgets::toggle_class(&holder, "sn-focus-item", !inside && !w.has_css_class("sn-section-title"));
                    clear(&holder);
                    if let Some(p) = w.parent()
                        && let Some(b) = p.downcast_ref::<gtk::Box>() {
                            b.remove(w);
                        }
                    holder.append(w);
                }
                Item::Row(sec, i) => {
                    holder.remove_css_class("sn-focus-item");
                    li.set_selectable(true);
                    li.set_activatable(true);
                    li.set_focusable(true);
                    let row = holder_child::<TrackRow>(&holder, "trow", || TrackRow::new(&app, &pl));
                    row.bind(&app, sec, *i, li);
                }
                Item::Cards(cs, r) => {
                    holder.remove_css_class("sn-focus-item");
                    li.set_selectable(false);
                    li.set_activatable(false);
                    li.set_focusable(false);
                    let row = holder_child::<CardRow>(&holder, "crow", || CardRow::new(&app));
                    // Next to the focus too: Tab may come in next, and needs the cards built.
                    let near = pl.likely_visible(li.position()) || pl.near_focus(li.position());
                    row.bind(&app, cs, *r, pl.card_width(cs), near);
                    pl.schedule_art_pass();
                }
            }
        });
        factory.connect_unbind(|_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().unwrap();
            let Some(holder) = li.child().and_downcast::<gtk::Box>() else { return };
            // Fixed widgets go back to being free, so another holder can take them.
            if unsafe { holder.data::<&str>("kind") }.is_none() {
                clear(&holder);
            }
        });

        // The keyboard on a focused track row: its menu (Menu, Shift+F10), and in a playlist
        // Alt+↑ / Alt+↓ moves it (as a drag does).
        let pl_w = Rc::downgrade(&pl);
        let app_w = Rc::downgrade(app);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let (Some(pl), Some(app)) = (pl_w.upgrade(), app_w.upgrade()) else { return glib::Propagation::Proceed };
            let Some(row) = pl.focused_row() else { return glib::Propagation::Proceed };
            if crate::a11y::is_menu_key(key, mods) {
                row.menu_from_keyboard(&app);
                return glib::Propagation::Stop;
            }
            let alt_only = mods & (gdk::ModifierType::ALT_MASK | gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK) == gdk::ModifierType::ALT_MASK;
            let by = match key {
                gdk::Key::Up | gdk::Key::KP_Up if alt_only => -1,
                gdk::Key::Down | gdk::Key::KP_Down if alt_only => 1,
                _ => return glib::Propagation::Proceed,
            };
            if row.move_by(&app, by) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        pl.list.add_controller(keys);
        // Tab into a row of cards: see `tab`.
        let pl_w = Rc::downgrade(&pl);
        let nav = gtk::EventControllerKey::new();
        nav.set_propagation_phase(gtk::PropagationPhase::Capture);
        nav.connect_key_pressed(move |_, key, _, mods| {
            let other = mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
            let forward = match key {
                gdk::Key::Tab | gdk::Key::KP_Tab if !other && !mods.contains(gdk::ModifierType::SHIFT_MASK) => true,
                gdk::Key::ISO_Left_Tab | gdk::Key::Tab | gdk::Key::KP_Tab if !other => false,
                _ => return glib::Propagation::Proceed,
            };
            if pl_w.upgrade().is_some_and(|pl| pl.tab(forward)) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        pl.list.add_controller(nav);
        // Up at the top: see `before_key`.
        let pl_w = Rc::downgrade(&pl);
        let up = gtk::EventControllerKey::new();
        up.set_propagation_phase(gtk::PropagationPhase::Capture);
        up.connect_key_pressed(move |_, key, _, mods| {
            if pl_w.upgrade().is_some_and(|pl| pl.before_key(key, mods)) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        pl.list.add_controller(up);
        // Tab from outside: GTK enters the list at an item, but only one it has drawn. Coming
        // back from the player bar (Shift+Tab), the last item is off screen and can't take the
        // focus, so the scrolled window takes it itself, and the next Shift+Tab leaves the page
        // unseen. Go on to the page's first or last stop instead.
        let pl_w = Rc::downgrade(&pl);
        pl.scroller.connect_has_focus_notify(move |s| {
            if !s.has_focus() {
                return;
            }
            let pl_w = pl_w.clone();
            glib::idle_add_local_once(move || {
                if let Some(pl) = pl_w.upgrade()
                    && pl.scroller.has_focus()
                {
                    pl.focus_end(crate::a11y::tab_back());
                }
            });
        });

        let pl_w = Rc::downgrade(&pl);
        pl.list.connect_activate(move |_, pos| {
            if let Some(pl) = pl_w.upgrade() {
                pl.activate(pos);
            }
        });

        // Re-chunk card rows when the width changes.
        let probe = gtk::DrawingArea::new();
        probe.set_hexpand(true);
        probe.set_content_height(1);
        probe.set_can_target(false);
        let pl_w = Rc::downgrade(&pl);
        probe.connect_resize(move |_, w, _| {
            LAST_WIDTH.with(|c| c.set(w));
            if let Some(pl) = pl_w.upgrade()
                && pl.width.get() != w {
                    pl.width.set(w);
                    pl.relayout();
                    pl.schedule_art_pass();
                }
        });
        let probe_holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        probe_holder.append(&probe);
        probe_holder.set_valign(gtk::Align::End);
        probe_holder.set_can_target(false);
        pl.root.add_overlay(&probe_holder);

        // Back to the top, once the page has been scrolled a few screens down.
        let (top_rev, top, _) = crate::widgets::float_button("go-up-symbolic", "", "Back to top");
        top_rev.set_halign(gtk::Align::End);
        top_rev.set_margin_end(28);
        top_rev.set_margin_bottom(20);
        pl.root.add_overlay(&top_rev);
        let sw = pl.scroller.downgrade();
        top.connect_clicked(move |_| {
            if let Some(s) = sw.upgrade() {
                crate::widgets::smooth_scroll(&s, 0.0);
            }
        });

        // Sticky header once the hero is gone.
        let pl_w = Rc::downgrade(&pl);
        pl.scroller.vadjustment().connect_value_changed(move |adj| {
            if let Some(pl) = pl_w.upgrade() {
                crate::widgets::reveal(&pl.sticky, pl.past_header());
                crate::widgets::reveal(&top_rev, adj.value() > (adj.page_size() * 1.5).max(900.0));
                pl.schedule_art_pass();
            }
        });
        pl
    }

    /// Soon, load the covers of the card rows near the visible area and drop the far ones.
    /// (GTK keeps a few hundred rows alive; loading every cover would cost gigabytes.)
    pub fn schedule_art_pass(self: &Rc<Self>) {
        if self.art_pass_pending.replace(true) {
            return;
        }
        let w = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(16), move || {
            if let Some(pl) = w.upgrade() {
                pl.art_pass_pending.set(false);
                if !pl.art_pass() {
                    pl.art_pass_when_sized(30);
                }
            }
        });
    }

    /// The list has no size yet: try again on the next frames (a few times), so rows bound
    /// before the page was laid out don't stay empty until the next scroll.
    fn art_pass_when_sized(self: &Rc<Self>, tries: u32) {
        let w = Rc::downgrade(self);
        let left = Cell::new(tries);
        self.scroller.add_tick_callback(move |_, _| {
            let Some(pl) = w.upgrade() else { return glib::ControlFlow::Break };
            if pl.art_pass() || left.get() == 0 {
                return glib::ControlFlow::Break;
            }
            left.set(left.get() - 1);
            glib::ControlFlow::Continue
        });
    }

    /// Rows are bound before they have a place on screen. Guess from the item heights whether
    /// item `pos` will be in view, so the rows on screen are complete in the very first frame
    /// (the art pass corrects the guess right after).
    fn likely_visible(&self, pos: u32) -> bool {
        let adj = self.scroller.vadjustment();
        let view = if adj.page_size() > 1.0 { adj.page_size() } else { self.root.root().map_or(900.0, |r| r.height() as f64) };
        let (from, to) = (adj.value() - view * 0.25, adj.value() + view * 1.25);
        let text = f64::from(crate::cards::text_height().unwrap_or(56));
        let mut y = 0.0;
        for i in 0..=pos {
            let Some(obj) = self.model.item(i).and_downcast::<glib::BoxedAnyObject>() else { return false };
            let h = match &*obj.borrow::<Item>() {
                Item::Widget(w) if w.height() > 0 => f64::from(w.height()),
                Item::Widget(_) => 100.0,
                Item::Row(..) => 48.0,
                Item::Cards(cs, _) => f64::from(self.card_width(cs)) + text,
            };
            if i == pos {
                return y + h > from && y < to;
            }
            y += h;
            if y > to {
                return false;
            }
        }
        false
    }

    /// Mark the card rows near the visible area (they show their cards and covers) and the far
    /// ones. False when the list has no size yet, or rows on screen aren't laid out yet (just
    /// after the cards were replaced, e.g. by a filter): the caller tries again next frame.
    fn art_pass(&self) -> bool {
        let vh = self.scroller.height() as f32;
        if vh <= 0.0 || !self.list.is_mapped() {
            return false;
        }
        let mut complete = true;
        let mut c = self.list.first_child();
        while let Some(item) = c {
            c = item.next_sibling();
            let Some(holder) = item.first_child().and_downcast::<gtk::Box>() else { continue };
            let is_cards = unsafe { holder.data::<&str>("kind").map(|k| *k.as_ref() == "crow") }.unwrap_or(false);
            if !is_cards {
                continue;
            }
            let Some(row) = (unsafe { holder.data::<Rc<CardRow>>("obj") }).map(|r| unsafe { r.as_ref() }.clone()) else {
                continue;
            };
            let near = match holder.compute_bounds(&self.scroller) {
                Some(b) if item.is_mapped() && b.height() > 0.0 => b.y() + b.height() > -vh * 0.5 && b.y() < vh * 1.5,
                // Shown but not laid out yet: where it lands is unknown, so leave it as it is
                // (treating it as far dropped the covers on screen until the next scroll).
                _ if item.is_mapped() => {
                    complete = false;
                    continue;
                }
                _ => false,
            };
            row.set_near(near);
        }
        complete
    }

    pub fn set_sticky(&self, w: &impl IsA<gtk::Widget>) {
        self.sticky.set_child(Some(w));
    }

    /// The page has a sticky header and is scrolled far enough down for it. On a low hero it
    /// takes over as soon as it covers what is left of the hero, so there is always something
    /// at the top to drag the window by.
    pub fn past_header(&self) -> bool {
        let Some(bar) = self.sticky.child() else { return false };
        let hero = match self.blocks.borrow().first() {
            Some(Block::Widget(w)) => w.clone(),
            _ => return self.scroller.vadjustment().value() > f64::from(STICKY_AFTER),
        };
        if hero.is_mapped() && hero.height() > 0 {
            self.hero_height.set(hero.height());
        } else if self.hero_height.get() == 0 {
            // Opened further down (Back): the hero hasn't been on screen yet.
            self.hero_height.set(hero.measure(gtk::Orientation::Vertical, self.width.get().max(1)).1);
        }
        let bar = bar.measure(gtk::Orientation::Vertical, -1).1;
        self.scroller.vadjustment().value() > f64::from((self.hero_height.get() - bar).clamp(0, STICKY_AFTER))
    }

    /// Replace every block (search results, filtered card sections).
    pub fn set_blocks(&self, blocks: Vec<Block>) {
        *self.blocks.borrow_mut() = blocks;
        self.relayout();
    }

    /// Replace the blocks from index `from` on (keeps the hero and filter bar above).
    pub fn replace_tail(&self, from: usize, tail: Vec<Block>) {
        {
            let mut b = self.blocks.borrow_mut();
            b.truncate(from);
            b.extend(tail);
        }
        self.relayout();
    }

    /// Replace one block in place.
    pub fn replace_block(&self, i: usize, b: Block) {
        if let Some(slot) = self.blocks.borrow_mut().get_mut(i) {
            *slot = b;
        }
        self.relayout();
    }

    pub fn push(&self, b: Block) {
        self.blocks.borrow_mut().push(b);
    }

    pub fn widget(&self, w: impl IsA<gtk::Widget>) {
        self.push(Block::Widget(w.upcast()));
    }

    /// Rebuild the items from the blocks (after sorting, filtering or a width change).
    pub fn relayout(&self) {
        let w = self.width.get();
        let per_row = if w > 0 { ((w - SIDE_PAD + CARD_GAP) / (CARD_MIN + CARD_GAP)).clamp(2, 12) as usize } else { 6 };
        let mut items: Vec<glib::BoxedAnyObject> = Vec::new();
        for b in self.blocks.borrow().iter() {
            match b {
                Block::Widget(w) => items.push(glib::BoxedAnyObject::new(Item::Widget(w.clone()))),
                Block::Tracks(s) => {
                    for i in 0..s.len() {
                        items.push(glib::BoxedAnyObject::new(Item::Row(s.clone(), i)));
                    }
                }
                Block::Cards(cs) => {
                    cs.per_row.set(if cs.max_per_row > 0 { per_row.min(cs.max_per_row) } else { per_row });
                    for r in 0..cs.rows() {
                        items.push(glib::BoxedAnyObject::new(Item::Cards(cs.clone(), r)));
                    }
                }
            }
        }
        let keys: Vec<Key> = items.iter().map(|o| key(&o.borrow::<Item>(), w)).collect();
        let old = self.keys.replace(keys.clone());
        let pre = old.iter().zip(&keys).take_while(|(a, b)| a == b).count();
        let max_suf = old.len().min(keys.len()) - pre;
        let suf = old.iter().rev().zip(keys.iter().rev()).take(max_suf).take_while(|(a, b)| a == b).count();
        let removed = (old.len() - pre - suf) as u32;
        self.model.splice(pre as u32, removed, &items[pre..items.len() - suf]);
    }

    fn card_width(&self, cs: &CardSection) -> i32 {
        let n = cs.per_row.get().max(1) as i32;
        let w = match self.width.get() {
            0 => 1200,
            w => w,
        };
        ((w - SIDE_PAD - CARD_GAP * (n - 1)) / n).max(96)
    }

    /// Bind the card rows that exist again (artist pictures arrived).
    pub fn refresh_cards(&self, app: &Rc<App>) {
        let mut c = self.list.first_child();
        while let Some(item) = c {
            c = item.next_sibling();
            let Some(holder) = item.first_child().and_downcast::<gtk::Box>() else { continue };
            let is_cards = unsafe { holder.data::<&str>("kind").map(|k| *k.as_ref() == "crow") }.unwrap_or(false);
            if !is_cards {
                continue;
            }
            if let Some(row) = unsafe { holder.data::<Rc<CardRow>>("obj") } {
                unsafe { row.as_ref() }.rebind(app);
            }
        }
    }

    /// Update the playing mark and the likes of the track rows that exist. (Emitting
    /// items-changed with the same items does not rebind them: GTK keeps those rows.)
    pub fn refresh_rows(&self, app: &App) {
        self.each_row(|row| row.refresh_state(app), |_| {});
    }

    /// The Play buttons of the track rows and cards that exist: Pause on what is playing.
    pub fn refresh_play(&self, app: &App) {
        self.each_row(|row| row.show_play(app), |row| row.show_play(app));
    }

    /// Every track row and every row of cards GTK has built.
    fn each_row(&self, track: impl Fn(&TrackRow), cards: impl Fn(&CardRow)) {
        let mut c = self.list.first_child();
        while let Some(item) = c {
            c = item.next_sibling();
            let Some(holder) = item.first_child().and_downcast::<gtk::Box>() else { continue };
            match unsafe { holder.data::<&str>("kind").map(|k| *k.as_ref()) } {
                Some("trow") => {
                    if let Some(row) = unsafe { holder.data::<Rc<TrackRow>>("obj") } {
                        track(unsafe { row.as_ref() });
                    }
                }
                Some("crow") => {
                    if let Some(row) = unsafe { holder.data::<Rc<CardRow>>("obj") } {
                        cards(unsafe { row.as_ref() });
                    }
                }
                _ => {}
            }
        }
    }

    pub fn item(&self, pos: u32) -> Option<glib::BoxedAnyObject> {
        self.model.item(pos).and_downcast::<glib::BoxedAnyObject>()
    }

    fn activate(&self, pos: u32) {
        let Some(obj) = self.item(pos) else { return };
        if let Item::Row(sec, i) = &*obj.borrow::<Item>() {
            sec.play_from(*i);
        };
    }

    /// The selected track rows (section, row index), in list order.
    pub fn selected_rows(&self) -> Vec<(Rc<Section>, usize)> {
        let sel = self.selection.selection();
        let mut out = Vec::new();
        let n = sel.size();
        for k in 0..n {
            let pos = sel.nth(k as u32);
            if let Some(obj) = self.item(pos)
                && let Item::Row(s, i) = &*obj.borrow::<Item>() {
                    out.push((s.clone(), *i));
                }
        }
        out
    }

    /// Select only the row of track `t` (if the list has it).
    pub fn select_track(&self, t: usize) {
        if let Some(pos) = self.track_pos(t) {
            self.selection.select_item(pos, true);
        }
    }

    /// Make sure the row at `pos` is selected (keeping a multi-selection that contains it).
    /// How many cards the page shows (all its rows of cards).
    pub fn card_count(&self) -> usize {
        let shown = |cs: &CardSection| if cs.limit > 0 { cs.items.len().min(cs.limit) } else { cs.items.len() };
        self.blocks.borrow().iter().map(|b| if let Block::Cards(cs) = b { shown(cs) } else { 0 }).sum()
    }

    /// The list position of the item with the keyboard focus.
    pub fn focus_pos(&self) -> Option<u32> {
        let item = self.list.focus_child()?;
        let holder = item.first_child()?;
        unsafe { holder.data::<u32>("pos").map(|p| *p.as_ref()) }
    }

    /// Tab (`forward`) or Shift+Tab with the focus in the list, when it leaves its item for a
    /// row of cards. GTK moves the focus item by item, but only into widgets on screen: the
    /// next row of cards, below the view, would be skipped (and the focus would leave the
    /// list). So its cards are built if needed, and its first (or last) card focused; the list
    /// then scrolls to it. True when done here; anything else is left to GTK.
    pub fn tab(&self, forward: bool) -> bool {
        crate::widgets::stop_smooth_scroll(&self.scroller);
        let Some(item) = self.list.focus_child() else { return false };
        let Some(f) = self.focus_pos() else { return false };
        let dir = if forward { gtk::DirectionType::TabForward } else { gtk::DirectionType::TabBackward };
        // Within a row of cards, GTK does it (the row is on screen).
        let in_cards = |w: &gtk::Widget| unsafe { w.first_child().and_then(|h| h.data::<&str>("kind").map(|k| *k.as_ref() == "crow")) }.unwrap_or(false);
        if in_cards(&item) && item.child_focus(dir) {
            return true;
        }
        let Some(next) = (if forward { f.checked_add(1) } else { f.checked_sub(1) }) else { return false };
        let mut c = self.list.first_child();
        while let Some(w) = c {
            c = w.next_sibling();
            let Some(holder) = w.first_child() else { continue };
            if unsafe { holder.data::<u32>("pos").map(|p| *p.as_ref()) } != Some(next) {
                continue;
            }
            if !in_cards(&w) {
                return false;
            }
            // Leaving the item: unless something else in it takes the focus first.
            if !in_cards(&item) && item.child_focus(dir) {
                return true;
            }
            let Some(row) = (unsafe { holder.data::<Rc<CardRow>>("obj").map(|r| r.as_ref().clone()) }) else { return false };
            if row.focus_edge(!forward) {
                self.list.scroll_to(next, gtk::ListScrollFlags::NONE, None);
                return true;
            }
            return false;
        }
        false
    }

    /// Focus the page's last stop (or first), scrolled to it: see the scroller's focus above.
    pub fn focus_end(&self, last: bool) -> bool {
        let n = self.model.n_items();
        n > 0 && self.focus_item(if last { n - 1 } else { 0 }, None, last, false)
    }

    /// What the item at `pos` is.
    fn at(&self, pos: u32) -> Option<At> {
        Some(match &*self.item(pos)?.borrow::<Item>() {
            Item::Widget(_) => At::Widget,
            Item::Row(..) => At::Row,
            Item::Cards(cs, _) => At::Cards(cs.clone()),
        })
    }

    /// The widget GTK made for the item at `pos` (the holder inside its list item), if made.
    fn holder(&self, pos: u32) -> Option<gtk::Widget> {
        let mut c = self.list.first_child();
        while let Some(w) = c {
            c = w.next_sibling();
            if let Some(h) = w.first_child()
                && unsafe { h.data::<u32>("pos").map(|p| *p.as_ref()) } == Some(pos)
            {
                return Some(h);
            }
        }
        None
    }

    /// Scroll to the item at `pos` and return its holder. The scroll's FOCUS makes the item's
    /// widget at once even far from the view, and focuses an item that takes the focus itself
    /// (a row, a title) when the focus is in the list.
    fn holder_now(&self, pos: u32) -> Option<gtk::Widget> {
        self.list.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
        self.holder(pos)
    }

    /// The row of cards in a holder.
    fn card_row(holder: &gtk::Widget) -> Option<Rc<CardRow>> {
        let cards = unsafe { holder.data::<&str>("kind").map(|k| *k.as_ref() == "crow") }.unwrap_or(false);
        if !cards {
            return None;
        }
        unsafe { holder.data::<Rc<CardRow>>("obj").map(|r| r.as_ref().clone()) }
    }

    /// Focus the item at `pos`, scrolled into view: a row (`select`ed, as GTK's arrow keys
    /// do), a title, the card at `column` of a row of cards (else its first, or `last`), or a
    /// header's first (or `last`) button. False if nothing there takes the focus.
    fn focus_item(&self, pos: u32, column: Option<usize>, last: bool, select: bool) -> bool {
        match self.at(pos) {
            None => false,
            Some(At::Row) => {
                let flags = if select { gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT } else { gtk::ListScrollFlags::FOCUS };
                self.list.scroll_to(pos, flags, None);
                // FOCUS moves the focus only when it is in the list already (see `focus_entries`).
                if !self.list.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
                    self.list.grab_focus();
                }
                true
            }
            Some(At::Cards(_)) => {
                let Some(r) = self.holder_now(pos).as_ref().and_then(Self::card_row) else { return false };
                match column {
                    Some(i) => r.focus_index(i),
                    None => r.focus_edge(last),
                }
            }
            Some(At::Widget) => {
                let Some(h) = self.holder_now(pos) else { return false };
                let Some(item) = h.parent() else { return false };
                if item.has_focus() || (item.is_focusable() && item.grab_focus()) {
                    return true;
                }
                let stops = crate::a11y::focusables(&h);
                if last { stops.last() } else { stops.first() }.is_some_and(|w| w.grab_focus())
            }
        }
    }

    /// Whether the page list may take keys from `focus`: a card, a row or a title (the list
    /// item itself), or a plain button (Show all, Play all). Not a text field, a slider or a
    /// list of settings, which have their own arrows, Home and End.
    fn owns_keys(&self, focus: &gtk::Widget) -> bool {
        focus.has_css_class("sn-card")
            || self.list.focus_child().is_some_and(|i| &i == focus)
            || (focus.is::<gtk::Button>()
                && focus.ancestor(gtk::ListBox::static_type()).is_none()
                && focus.ancestor(gtk::FlowBox::static_type()).is_none())
    }

    /// Before the list handles a key; true when done here. GTK's own keys move the focus only
    /// to an item that takes it itself, which a row of cards (its cards do), a header with a
    /// button (Show all) and the page's hero aren't; and only up and down.
    /// - Left / Right go along a row of cards, on into the section's next or previous row.
    /// - Up / Down go to the next stop: in a row of cards, the card in the same column.
    /// - Page Up / Page Down from a card move as many rows as the view holds.
    /// - Up or Page Up that can't move the focus higher (on the first row: the hero, filter and
    ///   column titles above it aren't stops) shows the page's top instead, hero and all.
    /// - Home and End go to the first and last row or card (Home with the page's top).
    ///
    /// Row to row, GTK moves as usual (Shift and Ctrl extend the selection there).
    pub fn before_key(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        use gdk::Key;
        // A scroll to the top still sliding would take the view from what this key focuses.
        crate::widgets::stop_smooth_scroll(&self.scroller);
        if !(mods & gtk::accelerator_get_default_mod_mask()).is_empty() {
            return false;
        }
        let Some(focus) = self.list.root().and_then(|r| r.focus()) else { return false };
        if !self.owns_keys(&focus) {
            return false;
        }
        match key {
            Key::Home | Key::KP_Home => return self.go_home(),
            Key::End | Key::KP_End => return self.go_end(),
            _ => {}
        }
        let Some(f) = self.focus_pos() else { return false };
        if matches!(key, Key::Up | Key::KP_Up | Key::Page_Up | Key::KP_Page_Up) {
            let w = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                let Some(pl) = w.upgrade() else { return };
                if pl.focus_pos() == Some(f) && pl.only_widgets_above(f) {
                    crate::widgets::smooth_scroll(&pl.scroller, 0.0);
                }
            });
        }
        let here = self.at(f);
        // In the page's header (the hero, the filter, column titles): as GTK does.
        if matches!(here, Some(At::Widget)) && self.only_widgets_above(f) {
            return false;
        }
        let cards = matches!(here, Some(At::Cards(_)));
        match key {
            Key::Left | Key::KP_Left if cards => self.along_cards(f, false),
            Key::Right | Key::KP_Right if cards => self.along_cards(f, true),
            Key::Up | Key::KP_Up => self.step(f, false, false),
            Key::Down | Key::KP_Down => self.step(f, true, false),
            Key::Page_Up | Key::KP_Page_Up | Key::Page_Down | Key::KP_Page_Down if cards => {
                let down = matches!(key, Key::Page_Down | Key::KP_Page_Down);
                let h = self.list.focus_child().map_or(1, |i| i.height().max(1));
                let rows = ((self.scroller.vadjustment().page_size() / f64::from(h)) as usize).max(1);
                let mut moved = false;
                for _ in 0..rows {
                    let Some(p) = self.focus_pos() else { break };
                    if !self.step(p, down, true) {
                        break;
                    }
                    moved = true;
                }
                moved
            }
            _ => false,
        }
    }

    /// Left or Right on a card: the next card in its row, else the first (or last) of the
    /// section's next (or previous) row. At the section's ends it stays.
    fn along_cards(&self, f: u32, right: bool) -> bool {
        let Some(At::Cards(cs)) = self.at(f) else { return false };
        let Some(row) = self.holder(f).as_ref().and_then(Self::card_row) else { return false };
        let Some(i) = row.focused_index() else { return false };
        if right && i + 1 < row.count() {
            return row.focus_index(i + 1);
        }
        if !right && i > 0 {
            return row.focus_index(i - 1);
        }
        let next = if right { f.checked_add(1) } else { f.checked_sub(1) };
        if let Some(t) = next
            && let Some(At::Cards(other)) = self.at(t)
            && Rc::ptr_eq(&cs, &other)
        {
            self.focus_item(t, None, !right, false);
        }
        true
    }

    /// Up or Down from the item at `f`: the next stop. Into a row of cards, the card in the
    /// same column (the first, coming from a row or a title); into a header, its first button
    /// (going up, its last). Row to row it leaves the move to GTK, unless `always`.
    fn step(&self, f: u32, down: bool, always: bool) -> bool {
        let n = self.model.n_items();
        let next = |p: u32| if down { p.checked_add(1).filter(|&q| q < n) } else { p.checked_sub(1) };
        let Some(here) = self.at(f) else { return false };
        let Some(mut t) = next(f) else { return false };
        if !always && matches!(here, At::Row) && matches!(self.at(t), Some(At::Row)) {
            return false;
        }
        let column = match here {
            At::Cards(_) => self.holder(f).as_ref().and_then(Self::card_row).and_then(|r| r.focused_index()),
            _ => None,
        };
        loop {
            // Up into the page's header: as GTK does (and `before_key` shows the top).
            if !down && matches!(self.at(t), Some(At::Widget)) && self.only_widgets_above(t) {
                return false;
            }
            if self.focus_item(t, Some(column.unwrap_or(0)), !down, true) {
                return true;
            }
            // Nothing there to focus (a spacer): the next one.
            let Some(u) = next(t) else { return false };
            t = u;
        }
    }

    /// Home: the page's top, with its first row focused and selected (as GTK's Home would), or
    /// its first card.
    fn go_home(&self) -> bool {
        let n = self.model.n_items();
        let Some(pos) = (0..n).find(|&p| !matches!(self.at(p), Some(At::Widget))) else { return false };
        if self.focus_pos() == Some(pos) && matches!(self.at(pos), Some(At::Row)) {
            crate::widgets::smooth_scroll(&self.scroller, 0.0);
            return true;
        }
        // At the top first: the focus scroll then finds its item already in view.
        self.scroller.vadjustment().set_value(0.0);
        self.focus_item(pos, None, false, true)
    }

    /// End: the page's last row (selected) or card, or a last section's button.
    fn go_end(&self) -> bool {
        let n = self.model.n_items();
        for p in (0..n).rev() {
            if matches!(self.at(p), Some(At::Widget)) && self.only_widgets_above(p) {
                break;
            }
            if self.focus_item(p, None, true, true) {
                return true;
            }
        }
        false
    }

    /// Whether everything above `pos` is a plain widget (the hero, the filter bar, a title),
    /// none of them a row or a row of cards.
    fn only_widgets_above(&self, pos: u32) -> bool {
        (0..pos).all(|p| matches!(self.at(p), Some(At::Widget)))
    }

    /// A click took the focus into another item: stay where the page is. GTK scrolls to an item
    /// that gets the focus, and a tall one (a whole tab of Insights or Settings) goes to the top
    /// of the view: on the press already, so the button is no longer under the pointer when it
    /// is let go, and the click is lost.
    ///
    /// GTK does it at the next layout, from a place it remembers, and takes that place from the
    /// scroll position whenever it changes: so a step away and back, before anything is drawn.
    pub fn stay(&self) {
        let adj = self.scroller.vadjustment();
        let v = adj.value();
        adj.set_value(if v >= 1.0 { v - 1.0 } else { v + 1.0 });
        adj.set_value(v);
    }

    /// Once the list has scrolled to the newly focused item (after this frame), make sure the
    /// sticky header doesn't cover it. GTK scrolls just enough to show the item, so going up
    /// it lands at the top edge, under the header: scroll it to just below the header, or,
    /// near the page's top, to the top itself, hero and all.
    pub fn keep_focus_clear(self: &Rc<Self>) {
        if self.sticky.child().is_none() || self.clear_pending.replace(true) {
            return;
        }
        let Some(clock) = self.list.frame_clock() else {
            self.clear_pending.set(false);
            return;
        };
        let w = Rc::downgrade(self);
        let id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let id2 = id.clone();
        *id.borrow_mut() = Some(clock.connect_after_paint(move |clock| {
            if let Some(h) = id2.borrow_mut().take() {
                clock.disconnect(h);
            }
            if let Some(pl) = w.upgrade() {
                pl.clear_pending.set(false);
                pl.clear_focus_now();
            }
        }));
        clock.request_phase(gdk::FrameClockPhase::AFTER_PAINT);
    }

    /// The focused item's place in the view, and how much of the view's top the sticky header
    /// covers (0 while it's hidden).
    fn focus_place(&self) -> Option<(gtk::graphene::Rect, f32)> {
        let b = self.list.focus_child()?.compute_bounds(&self.scroller)?;
        let cover = match self.sticky.child() {
            Some(c) if self.sticky.reveals_child() => c.height() as f32,
            _ => 0.0,
        };
        Some((b, cover))
    }

    /// Whether the sticky header covers part of the focused item (for the self-test).
    pub fn focus_covered(&self) -> bool {
        self.focus_place().is_some_and(|(b, cover)| b.y() < cover - 0.5)
    }

    fn clear_focus_now(&self) {
        let Some((b, cover)) = self.focus_place() else { return };
        if b.y() >= cover - 0.5 {
            return;
        }
        let adj = self.scroller.vadjustment();
        let top = adj.value() as f32 + b.y();
        if top + b.height() <= adj.page_size() as f32 {
            crate::widgets::smooth_scroll(&self.scroller, 0.0);
        } else {
            adj.set_value(f64::from(top - cover));
        }
    }

    /// Whether `pos` is next to the focused item.
    fn near_focus(&self, pos: u32) -> bool {
        self.focus_pos().is_some_and(|f| f.abs_diff(pos) <= 2)
    }

    /// The track row with the keyboard focus (on it or in it).
    pub fn focused_row(&self) -> Option<Rc<TrackRow>> {
        let item = self.list.focus_child()?;
        let holder = item.first_child()?;
        let is_row = unsafe { holder.data::<&str>("kind").map(|k| *k.as_ref() == "trow") }.unwrap_or(false);
        if !is_row {
            return None;
        }
        unsafe { holder.data::<Rc<TrackRow>>("obj").map(|r| r.as_ref().clone()) }
    }

    /// Select and focus the rows of `entries` (entry indexes of this page's playlist), as a
    /// move with the keyboard left them.
    pub fn focus_entries(&self, entries: &[usize]) {
        let mut first = None;
        self.selection.unselect_all();
        for pos in 0..self.model.n_items() {
            let Some(obj) = self.item(pos) else { continue };
            if let Item::Row(s, i) = &*obj.borrow::<Item>()
                && s.row(*i).entry.is_some_and(|e| entries.contains(&e))
            {
                first.get_or_insert(pos);
                self.selection.select_item(pos, false);
            }
        }
        if let Some(pos) = first {
            // FOCUS moves the focus only when it is in the list already; otherwise the list
            // remembers the item, and its grab_focus goes there.
            self.list.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
            if !self.list.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
                self.list.grab_focus();
            }
        }
    }

    pub fn ensure_selected(&self, pos: u32) {
        if !self.selection.is_selected(pos) {
            self.selection.select_item(pos, true);
        }
    }

    /// Bring the row of track `t` into the middle of the view (if the list has it), unless it
    /// is in view already.
    pub fn reveal_track(&self, t: usize) {
        let Some(pos) = self.track_pos(t) else { return };
        // Once the page is laid out: GTK scrolls just enough to show the row (its height is
        // estimated until it is built), then the row, measured where it really is, is moved
        // to the middle over the next frames.
        let (list, s) = (self.list.clone(), self.scroller.clone());
        glib::idle_add_local_once(move || {
            let before = s.vadjustment().value();
            if row_widget(&list, pos).and_then(|r| r.compute_bounds(&s)).is_some_and(|b| {
                let (y, h) = (f64::from(b.y()), f64::from(b.height()));
                y >= 0.0 && y + h <= f64::from(s.height())
            }) {
                return;
            }
            list.scroll_to(pos, gtk::ListScrollFlags::NONE, None);
            let frames = std::cell::Cell::new(0);
            s.add_tick_callback(move |s, _| {
                frames.set(frames.get() + 1);
                let adj = s.vadjustment();
                if let Some(b) = row_widget(&list, pos).and_then(|r| r.compute_bounds(s))
                    && (adj.value() - before).abs() > 0.5
                {
                    let (y, h) = (f64::from(b.y()), f64::from(b.height()));
                    let want = (f64::from(s.height()) - h) / 2.0;
                    let to = (adj.value() + y - want).clamp(0.0, (adj.upper() - adj.page_size()).max(0.0));
                    if (to - adj.value()).abs() < 1.0 {
                        return glib::ControlFlow::Break;
                    }
                    adj.set_value(to);
                }
                if frames.get() >= 20 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
            });
        });
    }

    /// The list position of track `t`'s first row.
    fn track_pos(&self, t: usize) -> Option<u32> {
        (0..self.model.n_items()).find(|&p| self.item(p).is_some_and(|o| matches!(&*o.borrow::<Item>(), Item::Row(s, i) if s.row(*i).track == Some(t))))
    }

    /// Where track `t`'s row is in the view: its top and the view's height (checks).
    pub fn track_row_y(&self, t: usize) -> Option<(f64, f64)> {
        let b = row_widget(&self.list, self.track_pos(t)?)?.compute_bounds(&self.scroller)?;
        Some((f64::from(b.y()), f64::from(self.scroller.height())))
    }

    pub fn scroll_value(&self) -> f64 {
        self.scroller.vadjustment().value()
    }

    /// How far down it can scroll.
    pub fn scroll_max(&self) -> f64 {
        let a = self.scroller.vadjustment();
        (a.upper() - a.page_size()).max(0.0)
    }

    /// Relayout after a filter or sort change, staying where the user is (GTK would otherwise
    /// follow the focused or selected row to its new position).
    pub fn relayout_in_place(&self) {
        let v = self.scroll_value();
        self.selection.unselect_all();
        self.relayout();
        self.restore_scroll(v);
    }

    /// The items in view, with how far each one's top is from the view's top.
    pub fn anchor(&self) -> Vec<(u32, f64)> {
        let mut out = Vec::new();
        let vh = f64::from(self.scroller.height());
        let mut c = self.list.first_child();
        while let Some(item) = c {
            c = item.next_sibling();
            let Some(holder) = item.first_child() else { continue };
            let Some(pos) = (unsafe { holder.data::<u32>("pos") }).map(|p| unsafe { *p.as_ref() }) else { continue };
            let Some(b) = item.compute_bounds(&self.scroller) else { continue };
            let y = f64::from(b.y());
            if item.is_mapped() && y + f64::from(b.height()) > 0.0 && y < vh {
                out.push((pos, y));
            }
        }
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        out
    }

    /// Scroll so the items `anchor` lists sit where they were (lined up on the first of them
    /// laid out here). Returns how far it had to move (`None`: none of them is laid out yet).
    fn align_to(&self, anchor: &[(u32, f64)]) -> Option<f64> {
        let mut here = std::collections::HashMap::new();
        let mut c = self.list.first_child();
        while let Some(item) = c {
            c = item.next_sibling();
            let Some(holder) = item.first_child() else { continue };
            if let Some(pos) = (unsafe { holder.data::<u32>("pos") }).map(|p| unsafe { *p.as_ref() })
                && item.is_mapped()
                && let Some(b) = item.compute_bounds(&self.scroller)
            {
                here.insert(pos, f64::from(b.y()));
            }
        }
        let d = anchor.iter().find_map(|(pos, y)| here.get(pos).map(|now| now - y))?;
        if d.abs() >= 0.5 {
            let adj = self.scroller.vadjustment();
            adj.set_value(adj.value() + d);
        }
        Some(d)
    }

    /// This page was rebuilt in place and sits hidden in `slot` on top of `old`. It takes over
    /// once its list is back at scroll position `v`, lined up on the old page's top item, and
    /// has stayed there for two frames; until then the old page stays on screen, so the
    /// rebuilt page doesn't flash its top first. (The list corrects its height estimates in
    /// the first frames, so the position is checked against the item, not just the value.)
    pub fn take_over(self: &Rc<Self>, slot: &gtk::Overlay, old: &gtk::Widget, v: f64, anchor: Vec<(u32, f64)>) {
        let new = self.root.clone();
        new.set_opacity(0.0);
        new.set_can_target(false);
        old.set_can_target(false);
        let (slot_w, old_w, pl_w) = (slot.downgrade(), old.downgrade(), Rc::downgrade(self));
        let start = std::time::Instant::now();
        let settled = Cell::new(0u8);
        // The scroll position the last frame was laid out at: item positions are only true
        // for it. (Lined up against positions from before a scroll was restored, the offset
        // counted twice: a tall page landed a screen or more further down.)
        let laid_out_at = Cell::new(f64::NAN);
        new.add_tick_callback(move |new, _| {
            let Some(pl) = pl_w.upgrade().filter(|_| new.parent().is_some()) else {
                return glib::ControlFlow::Break; // replaced in the meantime
            };
            let adj = pl.scroller.vadjustment();
            let current = adj.value() == laid_out_at.get();
            let near = adj.page_size() > 0.0 && (adj.value() - v).abs() < adj.page_size();
            let in_place = current && near && (anchor.is_empty() || pl.align_to(&anchor).is_some_and(|d| d.abs() < 0.5));
            laid_out_at.set(adj.value());
            settled.set(if in_place { settled.get() + 1 } else { 0 });
            if settled.get() >= 2 || start.elapsed() > std::time::Duration::from_millis(900) {
                new.set_opacity(1.0);
                new.set_can_target(true);
                if let (Some(slot), Some(old)) = (slot_w.upgrade(), old_w.upgrade())
                    && old.parent().as_ref() == Some(slot.upcast_ref())
                {
                    slot.remove_overlay(&old);
                }
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    pub fn restore_scroll(&self, v: f64) {
        // After GTK has settled the focus (it would scroll to a focused row), and once the list
        // knows its full height. (Set during the first layout instead, the list shows nothing
        // for a few frames: its rows are still laid out for the top.)
        let s = self.scroller.clone();
        glib::idle_add_local_once(move || crate::widgets::restore_scroll(&s, v));
    }
}

fn clear(holder: &gtk::Box) {
    while let Some(c) = holder.first_child() {
        holder.remove(&c);
    }
    unsafe {
        holder.steal_data::<&str>("kind");
    }
}

/// The recycled child of a holder (created on first use, replacing anything else there).
fn holder_child<T: 'static + Recyclable>(holder: &gtk::Box, kind: &'static str, make: impl FnOnce() -> Rc<T>) -> Rc<T> {
    let same = unsafe { holder.data::<&str>("kind").map(|k| *k.as_ref() == kind) }.unwrap_or(false);
    if same
        && let Some(r) = unsafe { holder.data::<Rc<T>>("obj") } {
            return unsafe { r.as_ref() }.clone();
        }
    clear(holder);
    let r = make();
    holder.append(r.root());
    unsafe {
        holder.set_data("kind", kind);
        holder.set_data("obj", r.clone());
    }
    r
}

pub trait Recyclable {
    fn root(&self) -> &gtk::Widget;
}

/// The built row widget at list position `pos`, if it is built.
fn row_widget(list: &gtk::ListView, pos: u32) -> Option<gtk::Widget> {
    let mut c = list.first_child();
    while let Some(item) = c {
        c = item.next_sibling();
        let Some(holder) = item.first_child() else { continue };
        if (unsafe { holder.data::<u32>("pos") }).is_some_and(|p| unsafe { *p.as_ref() } == pos) && item.is_mapped() {
            return Some(item);
        }
    }
    None
}
