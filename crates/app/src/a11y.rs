//! Accessibility: names for screen readers, and a keyboard way to everything the mouse does.
//!
//! The rules the app follows (checked with `tools/a11y_audit.py` and `--keywalk`):
//! - Every control has a name: icon buttons take theirs from the tooltip; where the tooltip
//!   isn't enough ("Play" on every card), [`name`] gives a fuller one.
//! - A clickable thing that isn't a button (a card, a queue row, the player bar's cover) is
//!   focusable and Enter does what a click does ([`on_enter`]).
//! - A row or card is one stop for Tab; what its small buttons do is in its menu, which the
//!   Menu key and Shift+F10 open ([`on_menu_key`]) as a right-click does.
//! - What a drag reorders, Alt+↑ / Alt+↓ moves one place ([`on_move_keys`]).

use std::cell::Cell;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

thread_local! {
    /// Whether the last Tab went backward (Shift+Tab): see [`watch_keys`].
    static TAB_BACK: Cell<bool> = const { Cell::new(false) };
    /// When the last key was pressed: see [`key_just_pressed`].
    static LAST_KEY: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    /// When a mouse button or a finger last went down or up: see [`pointer_just_used`].
    static LAST_POINTER: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

/// Whether a key was pressed just now: a focus change that follows one is the keyboard's.
pub fn key_just_pressed() -> bool {
    LAST_KEY.with(Cell::get).is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500))
}

fn note_key() {
    LAST_KEY.with(|k| k.set(Some(std::time::Instant::now())));
}

/// Whether the mouse or a finger was pressed or let go just now, after the last key: a focus
/// change that follows is a click's.
pub fn pointer_just_used() -> bool {
    LAST_POINTER.with(Cell::get).is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500) && LAST_KEY.with(Cell::get).is_none_or(|k| k < t))
}

/// (The checks call it too, before what a click does.)
pub fn note_pointer() {
    LAST_POINTER.with(|p| p.set(Some(std::time::Instant::now())));
}

/// Watch the clicks and touches on their way (each goes on as usual), for
/// [`pointer_just_used`].
pub fn watch_pointer(window: &impl IsA<gtk::Widget>) {
    let c = gtk::EventControllerLegacy::new();
    c.set_propagation_phase(gtk::PropagationPhase::Capture);
    c.connect_event(|_, e| {
        use gdk::EventType::{ButtonPress, ButtonRelease, TouchBegin, TouchEnd};
        if matches!(e.event_type(), ButtonPress | ButtonRelease | TouchBegin | TouchEnd) {
            note_pointer();
        }
        glib::Propagation::Proceed
    });
    window.add_controller(c);
}

/// The name a screen reader says for `w`.
pub fn name(w: &impl IsA<gtk::Accessible>, text: &str) {
    w.update_property(&[gtk::accessible::Property::Label(text)]);
}

/// What a screen reader says after the name (a state, a hint).
pub fn describe(w: &impl IsA<gtk::Accessible>, text: &str) {
    w.update_property(&[gtk::accessible::Property::Description(text)]);
}

/// The value a slider reads out ("1:23 of 4:56" rather than "83").
pub fn value_text(w: &impl IsA<gtk::Accessible>, text: &str) {
    w.update_property(&[gtk::accessible::Property::ValueText(text)]);
}

/// Name a search field by what it searches (its placeholder isn't read as a name), both the
/// field and the text inside it that has the focus.
pub fn name_field(e: &gtk::SearchEntry, text: &str) {
    name(e, text);
    if let Some(t) = e.delegate()
        && let Some(w) = t.dynamic_cast_ref::<gtk::Widget>()
    {
        name(w, text);
    }
}

/// Press `key` (no modifiers) as the keyboard would, for `--keywalk-key`: Tab as
/// [`press_tab`]; any other key through the page list's own handler first, then the key
/// bindings of the focused widget and its containers (a list's arrow keys).
pub fn press_key(app: &crate::app::App, key: gdk::Key) {
    match key {
        gdk::Key::Tab => return press_tab(app, true),
        gdk::Key::ISO_Left_Tab => return press_tab(app, false),
        _ => {}
    }
    note_key();
    let Some(focus) = gtk::prelude::GtkWindowExt::focus(&app.window) else { return };
    if let Some(pl) = app.page_list()
        && focus.is_ancestor(&pl.list)
        && pl.before_key(key, gdk::ModifierType::empty())
    {
        return;
    }
    let mut w = Some(focus);
    while let Some(x) = w {
        let ctrls = x.observe_controllers();
        for i in 0..ctrls.n_items() {
            let Some(sc) = ctrls.item(i).and_downcast::<gtk::ShortcutController>() else { continue };
            for j in 0..sc.n_items() {
                let Some(s) = sc.item(j).and_downcast::<gtk::Shortcut>() else { continue };
                let hit = s.trigger().and_downcast::<gtk::KeyvalTrigger>().is_some_and(|t| t.keyval() == key && t.modifiers().is_empty());
                if hit && s.action().is_some_and(|a| a.activate(gtk::ShortcutActionFlags::empty(), &x, s.arguments().as_ref())) {
                    return;
                }
            }
        }
        w = x.parent();
    }
}

/// Watch the keys on their way (each goes on as usual): when the last one was pressed
/// ([`key_just_pressed`]), and which way each Tab goes, for a widget that takes the focus coming
/// from outside and must pick its first or last stop (`PageList::focus_end`).
pub fn watch_keys(window: &impl IsA<gtk::Widget>) {
    let k = gtk::EventControllerKey::new();
    k.set_propagation_phase(gtk::PropagationPhase::Capture);
    k.connect_key_pressed(|_, key, _, mods| {
        note_key();
        if matches!(key, gdk::Key::Tab | gdk::Key::KP_Tab | gdk::Key::ISO_Left_Tab) {
            TAB_BACK.with(|b| b.set(key == gdk::Key::ISO_Left_Tab || mods.contains(gdk::ModifierType::SHIFT_MASK)));
        }
        glib::Propagation::Proceed
    });
    window.add_controller(k);
}

/// Whether the last Tab went backward.
pub fn tab_back() -> bool {
    TAB_BACK.with(Cell::get)
}

/// What can take the keyboard focus in `w` (itself included), in Tab order.
pub fn focusables(w: &gtk::Widget) -> Vec<gtk::Widget> {
    fn walk(w: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        if !w.is_visible() || !w.can_focus() || !w.is_sensitive() {
            return;
        }
        if w.is_focusable() {
            out.push(w.clone());
        }
        let mut c = w.first_child();
        while let Some(k) = c {
            walk(&k, out);
            c = k.next_sibling();
        }
    }
    let mut out = Vec::new();
    walk(w, &mut out);
    out
}

/// Whether `w` or anything inside it can take the keyboard focus.
pub fn has_focusable(w: &gtk::Widget) -> bool {
    if !w.is_visible() {
        return false;
    }
    if w.is_focusable() && w.can_focus() && w.is_sensitive() {
        return true;
    }
    let mut c = w.first_child();
    while let Some(k) = c {
        if has_focusable(&k) {
            return true;
        }
        c = k.next_sibling();
    }
    false
}

/// The text of the labels inside `w`, in order ("Continue playing", a hint's sentence).
pub fn text_of(w: &gtk::Widget) -> String {
    fn walk(w: &gtk::Widget, out: &mut Vec<String>) {
        if !w.is_visible() {
            return;
        }
        if let Some(l) = w.downcast_ref::<gtk::Label>() {
            let t = l.text();
            if !t.trim().is_empty() {
                out.push(t.trim().to_string());
            }
            return;
        }
        let mut c = w.first_child();
        while let Some(k) = c {
            walk(&k, out);
            c = k.next_sibling();
        }
    }
    let mut out = Vec::new();
    walk(w, &mut out);
    out.join(", ")
}

fn is_enter(key: gdk::Key) -> bool {
    matches!(key, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter)
}

fn no_mods(m: gdk::ModifierType) -> bool {
    !m.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SHIFT_MASK)
}

/// Enter on `w` (focused, or something inside it) does `f`, as a click on it does.
pub fn on_enter(w: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, mods| {
        if is_enter(key) && no_mods(mods) {
            f();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    w.add_controller(keys);
}

/// Whether this key press opens a context menu: the Menu key, or Shift+F10.
pub fn is_menu_key(key: gdk::Key, mods: gdk::ModifierType) -> bool {
    let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
    let other = mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
    !other && (key == gdk::Key::Menu || (key == gdk::Key::F10 && shift))
}

/// The Menu key or Shift+F10 on `w` (or inside it) opens the menu a right-click opens; `f`
/// gets `w`, to show the menu at.
pub fn on_menu_key(w: &impl IsA<gtk::Widget>, f: impl Fn(&gtk::Widget) + 'static) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |c, key, _, mods| {
        if is_menu_key(key, mods)
            && let Some(w) = c.widget()
        {
            f(&w);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    w.add_controller(keys);
}

/// Alt+↑ / Alt+↓ on `w` (or inside it): `f(-1)` or `f(1)`, to move it one place.
pub fn on_move_keys(w: &impl IsA<gtk::Widget>, f: impl Fn(i32) + 'static) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, mods| {
        let alt = mods.contains(gdk::ModifierType::ALT_MASK);
        let other = mods.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK);
        if alt && !other {
            match key {
                gdk::Key::Up | gdk::Key::KP_Up => {
                    f(-1);
                    return glib::Propagation::Stop;
                }
                gdk::Key::Down | gdk::Key::KP_Down => {
                    f(1);
                    return glib::Propagation::Stop;
                }
                _ => {}
            }
        }
        glib::Propagation::Proceed
    });
    w.add_controller(keys);
}

/// Make a clickable widget that isn't a button reachable with Tab: focusable, Enter does
/// `f`, and it has a name. A `gtk::Box` never takes the focus itself (it passes it to its
/// children): use an overlay or a grid, built with the role it should have.
pub fn clickable(w: &impl IsA<gtk::Widget>, label: &str, f: impl Fn() + 'static) {
    w.set_focusable(true);
    w.set_focus_on_click(false);
    name(w.upcast_ref::<gtk::Widget>(), label);
    on_enter(w, f);
}

/// One press of Tab as the app handles it: the page list first (it moves into rows of cards
/// below the view), then GTK's focus chain, which starts over after the last stop. For checks
/// (`--keywalk`, the self-test); the real key goes the same way (see `list.rs`).
pub fn press_tab(app: &crate::app::App, forward: bool) {
    TAB_BACK.with(|b| b.set(!forward));
    note_key();
    if app.page_list().is_some_and(|pl| pl.tab(forward)) {
        return;
    }
    let win: &gtk::Widget = app.window.upcast_ref();
    let dir = if forward { gtk::DirectionType::TabForward } else { gtk::DirectionType::TabBackward };
    if !win.child_focus(dir) {
        gtk::prelude::GtkWindowExt::set_focus(&app.window, None::<&gtk::Widget>);
        win.child_focus(dir);
    }
}
