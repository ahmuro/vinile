//! Small shared widget helpers.

use adw::prelude::*;
use gtk::pango;

use crate::art::Art;

pub fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for c in class.split(' ').filter(|c| !c.is_empty()) {
        l.add_css_class(c);
    }
    l
}

pub fn ellipsized(text: &str, class: &str) -> gtk::Label {
    let l = label(text, class);
    l.set_ellipsize(pango::EllipsizeMode::End);
    l.set_single_line_mode(true);
    l
}

pub fn icon_button(icon: &str, tooltip: &str, classes: &[&str]) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.set_tooltip_text(Some(tooltip));
    b.add_css_class("sn-icon");
    for c in classes {
        b.add_css_class(c);
    }
    b.set_valign(gtk::Align::Center);
    b.set_focus_on_click(false);
    b
}

/// A button with an icon and a text label.
pub fn text_button(icon: &str, text: &str, class: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.add_css_class(class);
    let r = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    if !icon.is_empty() {
        r.append(&gtk::Image::from_icon_name(icon));
    }
    r.append(&gtk::Label::new(Some(text)));
    b.set_child(Some(&r));
    b.set_focus_on_click(false);
    b
}

pub fn toggle_class(w: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        w.add_css_class(class);
    } else {
        w.remove_css_class(class);
    }
}

pub fn cover(art: Option<&Art>, size: i32, class: &str) -> gtk::Image {
    let img = gtk::Image::new();
    set_cover(&img, art, size);
    img.set_pixel_size(size);
    img.set_overflow(gtk::Overflow::Hidden);
    img.add_css_class("sn-cover");
    for c in class.split(' ').filter(|c| !c.is_empty()) {
        img.add_css_class(c);
    }
    img.set_halign(gtk::Align::Start);
    img.set_valign(gtk::Align::Center);
    img
}

pub fn set_cover(img: &gtk::Image, art: Option<&Art>, size: i32) {
    // Not yet realized widgets report scale 1: assume 2 so HiDPI screens stay sharp.
    set_cover_at(img, art, size, img.scale_factor().max(2));
}

/// [`set_cover`] at a known scale (the widget is on screen).
pub fn set_cover_at(img: &gtk::Image, art: Option<&Art>, size: i32, scale: i32) {
    match art {
        Some(a) => img.set_paintable(Some(&a.for_size(size, scale))),
        None => {
            img.set_icon_name(Some("vinile-album-symbolic"));
        }
    }
    if art.is_none() {
        img.add_css_class("sn-noart");
    } else {
        img.remove_css_class("sn-noart");
    }
}

/// 2×2 mosaic of up to four covers.
pub fn mosaic(arts: &[Art], size: i32) -> gtk::Widget {
    if arts.len() < 4 {
        return cover(arts.first(), size, "r6").upcast();
    }
    let grid = gtk::Grid::new();
    grid.set_overflow(gtk::Overflow::Hidden);
    grid.add_css_class("sn-cover");
    grid.add_css_class("r6");
    grid.set_size_request(size, size);
    grid.set_halign(gtk::Align::Start);
    grid.set_valign(gtk::Align::Center);
    for (i, a) in arts.iter().take(4).enumerate() {
        let p = gtk::Image::from_paintable(Some(&a.for_size(size / 2, 2)));
        p.set_pixel_size(size / 2);
        grid.attach(&p, (i % 2) as i32, (i / 2) as i32, 1, 1);
    }
    grid.upcast()
}

pub fn fmt_duration(secs: f64) -> String {
    let s = secs.round().max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// "1 h 47 min" / "43 min"
pub fn fmt_total(secs: f64) -> String {
    let mins = (secs / 60.0).round() as u64;
    if mins >= 60 { format!("{} h {} min", mins / 60, mins % 60) } else { format!("{mins} min") }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", fmt_count(n), if n == 1 { one } else { many })
}

/// 2821 → "2,821"
pub fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Local date/time of a unix-ms timestamp in a short form ("Today 21:04", "2026-11-30").
pub fn fmt_when(ms: i64) -> String {
    let Ok(d) = glib::DateTime::from_unix_local(ms / 1000) else { return String::new() };
    let Ok(now) = glib::DateTime::now_local() else { return String::new() };
    let day = |x: &glib::DateTime| (x.year(), x.day_of_year());
    let fmt = |f: &str| d.format(f).map(|s| s.to_string()).unwrap_or_default();
    if day(&d) == day(&now) {
        fmt("Today %H:%M")
    } else if now.add_days(-1).map(|y| day(&y) == day(&d)).unwrap_or(false) {
        fmt("Yesterday %H:%M")
    } else {
        fmt("%Y-%m-%d")
    }
}

use gtk::glib;

/// Animate a scroller to `to` (quick, eased; long jumps don't crawl through every row).
pub fn smooth_scroll(scroller: &gtk::ScrolledWindow, to: f64) {
    let adj = scroller.vadjustment();
    let from = adj.value();
    let to = to.clamp(0.0, (adj.upper() - adj.page_size()).max(0.0));
    if (from - to).abs() < 1.0 {
        return;
    }
    stop_smooth_scroll(scroller);
    let target = adw::PropertyAnimationTarget::new(&adj, "value");
    let a = adw::TimedAnimation::new(scroller, from, to, 280, target);
    a.set_easing(adw::Easing::EaseOutCubic);
    a.play();
    unsafe { scroller.set_data("sn-smooth-scroll", a) };
}

/// Stop a `smooth_scroll` where it is (the keyboard has moved on: its own scroll must win).
pub fn stop_smooth_scroll(scroller: &gtk::ScrolledWindow) {
    if let Some(a) = unsafe { scroller.steal_data::<adw::TimedAnimation>("sn-smooth-scroll") } {
        a.pause();
    }
}

/// Set a scroller's position once it can reach it. A freshly built list only knows its full
/// height after a layout pass, and setting the value earlier clamps it to the top.
pub fn restore_scroll(scroller: &gtk::ScrolledWindow, v: f64) {
    let adj = scroller.vadjustment();
    if v <= 0.0 {
        return;
    }
    let fits = move |a: &gtk::Adjustment| a.page_size() > 0.0 && a.upper() - a.page_size() >= v - 0.5;
    if fits(&adj) {
        adj.set_value(v);
        return;
    }
    let id: std::rc::Rc<std::cell::RefCell<Option<glib::SignalHandlerId>>> = Default::default();
    let id2 = id.clone();
    let handler = adj.connect_changed(move |a| {
        if fits(a) {
            a.set_value(v);
            if let Some(h) = id2.borrow_mut().take() {
                a.disconnect(h);
            }
        }
    });
    *id.borrow_mut() = Some(handler);
    // Give up after a moment (the content got shorter): go as far as it allows.
    let aw = adj.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
        if let (Some(a), Some(h)) = (aw.upgrade(), id.borrow_mut().take()) {
            a.disconnect(h);
            a.set_value(v.min(a.upper() - a.page_size()));
        }
    });
}

/// A small floating pill button (overlaid on a scroller), hidden until revealed.
pub fn float_button(icon: &str, text: &str, tooltip: &str) -> (gtk::Revealer, gtk::Button, gtk::Image) {
    let b = gtk::Button::new();
    b.add_css_class("sn-float");
    b.set_tooltip_text(Some(tooltip));
    b.set_focus_on_click(false);
    let r = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let img = gtk::Image::from_icon_name(icon);
    r.append(&img);
    if !text.is_empty() {
        r.append(&gtk::Label::new(Some(text)));
    } else {
        b.add_css_class("round");
    }
    b.set_child(Some(&r));
    let rev = gtk::Revealer::new();
    rev.set_transition_type(gtk::RevealerTransitionType::Crossfade);
    rev.set_transition_duration(150);
    rev.set_child(Some(&b));
    rev.set_valign(gtk::Align::End);
    rev.set_can_target(false);
    rev.set_margin_bottom(16);
    (rev, b, img)
}

/// Show or hide a floating button (hidden ones don't take clicks).
pub fn reveal(rev: &gtk::Revealer, on: bool) {
    if rev.reveals_child() != on {
        rev.set_reveal_child(on);
        rev.set_can_target(on);
    }
}
