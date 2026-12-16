//! The player bar: now playing, transport and progress, panels and device volume.

use adw::prelude::*;

use crate::widgets::{ellipsized, icon_button, label};

/// The player bar's live widgets (the controller connects and updates them).
#[derive(Clone)]
pub struct Bar {
    pub root: gtk::Widget,
    pub cover: gtk::Image,
    /// Shown over the cover on hover: what a click does (open or close the cover view).
    pub cover_hint: gtk::Image,
    /// No wider than [`TITLE_MAX`]; a longer title scrolls.
    pub title: crate::marquee::Marquee,
    pub like: gtk::Button,
    /// The track menu for what is playing.
    pub more: gtk::Button,
    pub artist: gtk::Label,
    pub tech: gtk::Label,
    /// The format line and the bit-perfect dot (hidden while nothing plays).
    pub techrow: gtk::Box,
    /// The dot and the words together (the tooltip and the hover are on it).
    pub bp_box: gtk::Box,
    pub bp_dot: gtk::Box,
    pub bp: gtk::Label,
    pub shuffle: gtk::Button,
    pub prev: gtk::Button,
    pub play: gtk::Button,
    pub next: gtk::Button,
    pub repeat: gtk::Button,
    pub pos: gtk::Label,
    pub seek: gtk::Scale,
    pub dur: gtk::Label,
    pub lyrics: gtk::Button,
    pub queue: gtk::Button,
    pub info: gtk::Button,
    pub mute: gtk::Button,
    pub volume: gtk::Scale,
}

/// The title's widest, in pixels: with the like and menu buttons and the cover, the left part
/// stays narrow enough that the controls keep to the middle of a 1440 px window.
pub const TITLE_MAX: i32 = 240;

pub fn player_bar() -> Bar {
    let bar = gtk::CenterBox::new();
    bar.add_css_class("sn-bar");

    // Left: now playing
    let left = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    left.set_size_request(300, -1);
    let cover_img = gtk::Image::new();
    cover_img.set_pixel_size(52);
    cover_img.set_overflow(gtk::Overflow::Hidden);
    cover_img.add_css_class("sn-cover");
    cover_img.set_valign(gtk::Align::Center);
    let (cover_box, cover_hint) = crate::coverview::hint_overlay(cover_img.upcast_ref(), false);
    cover_box.set_widget_name("bar-cover");
    left.append(&cover_box);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_valign(gtk::Align::Center);
    let tl = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let title = crate::marquee::Marquee::new("sn-now-title", TITLE_MAX);
    // Both lead somewhere (what is playing from, the artist): links to a screen reader.
    title.set_accessible_role(gtk::AccessibleRole::Link);
    tl.append(&title);
    let like = gtk::Button::from_icon_name("vinile-heart-symbolic");
    like.add_css_class("sn-like");
    like.add_css_class("inline");
    like.set_valign(gtk::Align::Center);
    like.set_tooltip_text(Some("Like"));
    like.set_focus_on_click(false);
    tl.append(&like);
    let more = gtk::Button::from_icon_name("view-more-symbolic");
    for c in ["sn-like", "inline", "sn-now-more"] {
        more.add_css_class(c);
    }
    more.set_valign(gtk::Align::Center);
    more.set_tooltip_text(Some("More"));
    more.set_focus_on_click(false);
    tl.append(&more);
    text.append(&tl);
    let artist = ellipsized("", "sn-bar-artist");
    artist.set_accessible_role(gtk::AccessibleRole::Link);
    // Like the title, never wider than the title row can be.
    artist.set_max_width_chars(32);
    text.append(&artist);
    let techrow = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let tech = label("", "sn-tech");
    techrow.append(&tech);
    // Bit-perfect or not: the dot carries the colour; the words stay quiet until hovered,
    // with the details in the tooltip (dot and words are one target).
    let bp_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    bp_box.add_css_class("sn-bp-box");
    bp_box.set_margin_start(4);
    bp_box.set_visible(false);
    let bp_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bp_dot.add_css_class("sn-bp-dot");
    bp_dot.set_valign(gtk::Align::Center);
    bp_box.append(&bp_dot);
    let bp = label("", "sn-bp");
    bp_box.append(&bp);
    techrow.append(&bp_box);
    text.append(&techrow);
    left.append(&text);
    bar.set_start_widget(Some(&left));

    // Centre: transport + progress
    let center = gtk::Box::new(gtk::Orientation::Vertical, 2);
    center.set_size_request(440, -1);
    let ctl = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    ctl.set_halign(gtk::Align::Center);
    let shuffle = icon_button("media-playlist-shuffle-symbolic", "Shuffle", &[]);
    let prev = icon_button("media-skip-backward-symbolic", "Previous (Ctrl+←)", &[]);
    let play = gtk::Button::from_icon_name("media-playback-start-symbolic");
    play.add_css_class("sn-play");
    play.set_tooltip_text(Some("Play (Space)"));
    let next = icon_button("media-skip-forward-symbolic", "Next (Ctrl+→)", &[]);
    let repeat = icon_button("media-playlist-repeat-symbolic", "Repeat: off", &[]);
    for b in [&shuffle, &prev, &play, &next, &repeat] {
        b.set_focus_on_click(false);
        ctl.append(b);
    }
    center.append(&ctl);
    let prog = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let pos = label("0:00", "sn-time");
    pos.set_width_chars(5);
    pos.set_xalign(1.0);
    prog.append(&pos);
    let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
    seek.set_draw_value(false);
    seek.set_hexpand(true);
    seek.add_css_class("sn-seek");
    seek.set_focus_on_click(false);
    seek.set_sensitive(false);
    prog.append(&seek);
    let dur = label("0:00", "sn-time");
    prog.append(&dur);
    center.append(&prog);
    // Up to 680 px; beyond that the gaps between the three sections grow instead.
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(680);
    clamp.set_tightening_threshold(680);
    clamp.set_child(Some(&center));
    clamp.set_hexpand(true);
    bar.set_center_widget(Some(&clamp));

    // Right: panels + volume
    let right = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    right.set_halign(gtk::Align::End);
    right.set_hexpand(true);
    let lyrics = icon_button("vinile-lyrics-symbolic", "Lyrics (Ctrl+Shift+L)", &[]);
    let queue = icon_button("vinile-queue-symbolic", "Queue (Ctrl+Shift+Q)", &[]);
    let info = icon_button("vinile-info-symbolic", "Track info (Ctrl+I)", &[]);
    let mute = icon_button("audio-volume-high-symbolic", "Mute device", &[]);
    for b in [&lyrics, &queue, &info, &mute] {
        b.set_focus_on_click(false);
        right.append(b);
    }
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    volume.set_draw_value(false);
    volume.set_size_request(110, -1);
    volume.add_css_class("sn-vol");
    volume.set_valign(gtk::Align::Center);
    volume.set_focus_on_click(false);
    volume.set_tooltip_text(Some("Device volume"));
    right.append(&volume);
    bar.set_end_widget(Some(&right));
    Bar {
        root: bar.upcast(),
        cover: cover_img,
        cover_hint,
        title,
        like,
        more,
        artist,
        tech,
        techrow,
        bp_box,
        bp_dot,
        bp,
        shuffle,
        prev,
        play,
        next,
        repeat,
        pos,
        seek,
        dur,
        lyrics,
        queue,
        info,
        mute,
        volume,
    }
}
