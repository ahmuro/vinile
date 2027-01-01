//! Page headers: the large hero (detail pages), the compact hero (collections), the sticky
//! header that replaces them once scrolled away, and the filter bar.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::app::App;
use crate::art::Art;
use crate::widgets::{ellipsized, label, text_button};

pub type PlayFn = Rc<dyn Fn(bool)>;
/// The queue context a Play button starts (it turns into Pause while that context plays).
pub type ContextFn = Rc<dyn Fn() -> String>;

#[derive(Clone)]
pub struct PlayAction {
    pub context: ContextFn,
    /// Start playing (the argument: shuffle).
    pub play: PlayFn,
}
pub type MoreFn = Rc<dyn Fn(&gtk::Widget)>;
/// An extra round button in the hero: (icon, tooltip, action).
pub type Extra<'a> = (&'a str, &'a str, Rc<dyn Fn()>);

pub struct HeroSpec<'a> {
    pub kind: &'a str,
    pub title: &'a str,
    pub meta: gtk::Widget,
    pub art: gtk::Widget,
    pub bg: Option<&'a Art>,
    pub on_play: Option<PlayAction>,
    pub more: Option<MoreFn>,
    /// Extra round buttons after Shuffle (icon, tooltip, action).
    pub extra: Vec<Extra<'a>>,
    /// A wide picture for the background instead of the blurred art (fanart.tv).
    pub banner: Option<gtk::gdk::Texture>,
    /// What the Radio button starts.
    pub radio: Option<crate::radio::Seed>,
}

fn actions(app: &Rc<App>, on_play: Option<PlayAction>, more: Option<MoreFn>, extra: Vec<Extra>, radio: Option<crate::radio::Seed>, compact: bool) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    if let Some(pa) = on_play {
        let text = if compact { "Play all" } else { "Play" };
        let play = text_button("media-playback-start-symbolic", text, "sn-primary");
        app.register_play_button(&play, &pa, Some(text));
        row.append(&play);
        let shuffle = text_button("media-playlist-shuffle-symbolic", "Shuffle", "sn-secondary");
        let cb = pa.play.clone();
        shuffle.connect_clicked(move |_| cb(true));
        row.append(&shuffle);
        if let (Some(seed), false) = (radio, compact) {
            let b = gtk::Button::from_icon_name("vinile-radio-symbolic");
            b.add_css_class("sn-round");
            let ready = app.radio_available() || app.settings.borrow().analysis;
            b.set_sensitive(ready);
            b.set_tooltip_text(Some(if ready { "Start radio" } else { "Radio needs audio analysis (Settings → Analysis)" }));
            let a = Rc::downgrade(app);
            b.connect_clicked(move |_| {
                if let Some(app) = a.upgrade() {
                    app.start_radio(seed.clone());
                }
            });
            row.append(&b);
        }
    }
    for (icon, tip, f) in extra {
        let b = gtk::Button::from_icon_name(icon);
        b.add_css_class("sn-round");
        b.set_tooltip_text(Some(tip));
        b.connect_clicked(move |_| f());
        row.append(&b);
    }
    if let Some(m) = more {
        let b = gtk::Button::from_icon_name("view-more-symbolic");
        b.add_css_class("sn-round");
        b.add_css_class("sn-hero-more");
        b.set_tooltip_text(Some("More"));
        b.connect_clicked(move |b| m(b.upcast_ref()));
        row.append(&b);
    }
    row
}

pub fn hero(app: &Rc<App>, spec: HeroSpec) -> gtk::Widget {
    let overlay = gtk::Overlay::new();
    if let Some(a) = spec.bg {
        overlay.add_css_class(&app.palettes.header_class(&a.palette));
    }
    let bg = gtk::Overlay::new();
    match (&spec.banner, spec.bg) {
        (Some(t), _) => bg.set_child(Some(&crate::backdrop::Backdrop::new(t, 0.7))),
        (None, Some(a)) if app.palettes.theme().artwork_headers() => bg.set_child(Some(&crate::backdrop::Backdrop::new(&a.blurred(), 0.55))),
        (None, _) => bg.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0))),
    }
    let tint = gtk::Box::new(gtk::Orientation::Vertical, 0);
    tint.add_css_class("sn-hero-tint");
    bg.add_overlay(&tint);
    overlay.set_child(Some(&bg));

    let content = gtk::Box::new(gtk::Orientation::Horizontal, 28);
    content.add_css_class("sn-hero");
    content.append(&spec.art);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 6);
    text.set_valign(gtk::Align::End);
    text.set_hexpand(true);
    text.append(&label(spec.kind, "sn-kind"));
    let title = ellipsized(spec.title, "sn-title");
    title.set_tooltip_text(Some(spec.title));
    text.append(&title);
    text.append(&spec.meta);
    let acts = actions(app, spec.on_play, spec.more, spec.extra, spec.radio, false);
    acts.set_margin_top(14);
    text.append(&acts);
    content.append(&text);
    overlay.add_overlay(&content);
    overlay.set_measure_overlay(&content, true);
    // Dragging the hero moves the window (buttons inside still receive clicks).
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&overlay));
    handle.upcast()
}

/// Compact header for collection pages (Tracks, Albums…): title, counts, Play all / Shuffle.
pub fn compact_hero(app: &Rc<App>, title: &str, meta: &str, art: Option<&Art>, on_play: Option<PlayAction>) -> gtk::Widget {
    let overlay = gtk::Overlay::new();
    if let Some(a) = art {
        overlay.add_css_class(&app.palettes.header_class(&a.palette));
    }
    let tint = gtk::Box::new(gtk::Orientation::Vertical, 0);
    tint.add_css_class("sn-hero-tint");
    tint.add_css_class("soft");
    overlay.set_child(Some(&tint));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    content.add_css_class("sn-hero");
    content.add_css_class("compact");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    text.set_hexpand(true);
    text.append(&label(title, "sn-title compact"));
    text.append(&label(meta, "sn-meta"));
    content.append(&text);
    let acts = actions(app, on_play, None, Vec::new(), None, true);
    acts.set_valign(gtk::Align::End);
    content.append(&acts);
    overlay.add_overlay(&content);
    overlay.set_measure_overlay(&content, true);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&overlay));
    handle.upcast()
}

/// The bar that appears at the top once the hero has scrolled away.
pub fn sticky(app: &Rc<App>, title: &str, art: Option<&Art>, on_play: Option<PlayAction>) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    b.add_css_class("sn-sticky");
    if let Some(a) = art {
        b.add_css_class(&app.palettes.header_class(&a.palette));
    }
    if let Some(pa) = on_play {
        let play = gtk::Button::from_icon_name("media-playback-start-symbolic");
        play.add_css_class("sn-sticky-play");
        // A circle, not stretched to the bar's height.
        play.set_valign(gtk::Align::Center);
        play.set_halign(gtk::Align::Center);
        app.register_play_button(&play, &pa, None);
        b.append(&play);
    }
    let t = ellipsized(title, "sn-sticky-title");
    t.set_hexpand(true);
    b.append(&t);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&b));
    handle.upcast()
}

/// "Artist · 2021 · 12 tracks · 43 min  [FLAC 24/96]" — parts with a link open that page.
pub fn meta_line(app: &Rc<App>, parts: &[(String, Option<String>)], badge: Option<&str>) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    b.add_css_class("sn-meta");
    let mut first = true;
    for (text, link) in parts.iter().filter(|(t, _)| !t.is_empty()) {
        if !first {
            b.append(&label("·", ""));
        }
        first = false;
        // Every part can shrink (a long list of artists must not widen the window); the short
        // ones keep their full width first, so the long one is what gets cut.
        let l = label("", "");
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_has_tooltip(true);
        let full = text.clone();
        l.connect_query_tooltip(move |l, _, _, _, tip| {
            if l.layout().is_ellipsized() {
                tip.set_text(Some(&full));
                true
            } else {
                false
            }
        });
        match link {
            Some(uri) => {
                l.set_markup(&format!("<a href=\"{uri}\">{}</a>", glib::markup_escape_text(text)));
                l.add_css_class("link");
                let a = Rc::downgrade(app);
                l.connect_activate_link(move |_, uri| {
                    if let Some(app) = a.upgrade() {
                        app.open_uri(uri);
                    }
                    glib::Propagation::Stop
                });
            }
            None => l.set_text(text),
        }
        b.append(&l);
    }
    if let Some(q) = badge {
        // Short and always shown in full (an ellipsizing label with letter spacing asks for a
        // little less than its text needs, so it was cut with room to spare).
        let l = label(q, "sn-badge");
        l.set_margin_start(6);
        l.set_valign(gtk::Align::Center);
        b.append(&l);
    }
    b.upcast()
}

/// The filter field under the hero, with optional extra controls on its right.
pub fn filter_bar(placeholder: &str, extra: &[gtk::Widget], on_change: impl Fn(&str) + 'static) -> (gtk::Widget, gtk::SearchEntry) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.add_css_class("sn-filterbar");
    let e = gtk::SearchEntry::new();
    e.set_placeholder_text(Some(placeholder));
    crate::a11y::name_field(&e, placeholder);
    e.add_css_class("sn-filter");
    e.set_size_request(280, -1);
    e.set_search_delay(120);
    // GTK also reports a "change" when nothing changed (just after the page appears); rebuilding
    // the list then would blank it for a frame.
    let last = std::cell::RefCell::new(String::new());
    e.connect_search_changed(move |e| {
        let text = e.text();
        if *last.borrow() != text.as_str() {
            *last.borrow_mut() = text.to_string();
            on_change(&text);
        }
    });
    row.append(&e);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);
    for w in extra {
        row.append(w);
    }
    (row.upcast(), e)
}

/// A round tile with an artist's initials, in their colours (no picture yet).
pub fn initials_tile(app: &Rc<App>, name: &str, colours: Option<&Art>, size: i32) -> gtk::Widget {
    let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
    tile.add_css_class("sn-genre-tile");
    tile.add_css_class("round");
    if let Some(a) = colours {
        tile.add_css_class(&app.palettes.class_for(&a.palette));
    }
    tile.set_size_request(size, size);
    tile.set_halign(gtk::Align::Start);
    tile.set_valign(gtk::Align::Center);
    let l = gtk::Label::new(Some(&crate::cards::initials(name)));
    l.add_css_class("sn-initials");
    l.set_vexpand(true);
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrSize::new_size_absolute(size * gtk::pango::SCALE * 3 / 10));
    l.set_attributes(Some(&attrs));
    tile.append(&l);
    tile.upcast()
}

pub fn section_title(text: &str) -> gtk::Widget {
    label(text, "sn-section-title").upcast()
}

/// A section title with a "Show all" link on the right.
pub fn section_title_more(text: &str, more: impl Fn() + 'static) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    b.add_css_class("sn-section-row");
    let t = label(text, "sn-section-title");
    t.set_hexpand(true);
    b.append(&t);
    let m = gtk::Button::with_label("Show all");
    m.add_css_class("sn-link-btn");
    m.connect_clicked(move |_| more());
    b.append(&m);
    b.upcast()
}

/// Centered message for empty pages.
pub fn empty(icon: &str, title: &str, body: &str) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.add_css_class("sn-empty");
    b.set_halign(gtk::Align::Center);
    let i = gtk::Image::from_icon_name(icon);
    i.set_pixel_size(40);
    b.append(&i);
    let t = label(title, "sn-empty-title");
    t.set_halign(gtk::Align::Center);
    b.append(&t);
    let l = label(body, "sn-empty-body");
    l.set_halign(gtk::Align::Center);
    l.set_justify(gtk::Justification::Center);
    l.set_wrap(true);
    l.set_max_width_chars(60);
    b.append(&l);
    b.upcast()
}
