//! The look the user can choose (Settings → General → Appearance): where the accent colour comes
//! from, what colours the page headers, and how dark the background is.
//!
//! All of it is CSS variables (see the top of `style.css`), written by [`crate::art::Palettes`]
//! together with the artwork's own colours, so a change shows at once on every page.

use std::rc::Rc;

use gtk::gdk;

use crate::app::App;
use crate::palette::{Palette, accent_of, tint_of};
use crate::settings::{AccentFrom, Background, HeaderTint, Settings};

/// Colours to pick from, with their names: the first is Vinile's own.
pub const PRESETS: [(&str, [u8; 3]); 10] = [
    ("Periwinkle", [0x9f, 0xb4, 0xff]),
    ("Sky blue", [0x7c, 0xc4, 0xf5]),
    ("Teal", [0x5f, 0xd0, 0xc0]),
    ("Green", [0x7f, 0xd1, 0x8b]),
    ("Yellow", [0xe6, 0xc6, 0x5c]),
    ("Orange", [0xf5, 0xab, 0x6a]),
    ("Coral", [0xf7, 0x9a, 0x90]),
    ("Pink", [0xf2, 0x9a, 0xc4]),
    ("Purple", [0xc9, 0xa4, 0xf5]),
    ("Silver", [0xc6, 0xc6, 0xcf]),
];

/// The header tint without any colour (also what shows while there is no artwork).
const NEUTRAL: [u8; 3] = [0x23, 0x23, 0x2b];

/// The settings worked out: what replaces the artwork's colours, and the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Theme {
    /// One accent everywhere; `None`: each picture's own.
    accent: Option<[u8; 3]>,
    /// One tint for every page header and the player bar; `None`: each picture's own.
    header: Option<[u8; 3]>,
    background: Background,
}

impl Theme {
    /// `desktop`: the desktop's accent colour, when it has one.
    pub fn new(s: &Settings, desktop: Option<[u8; 3]>) -> Theme {
        let base = match s.accent_from {
            AccentFrom::Artwork => None,
            AccentFrom::Desktop => Some(desktop.unwrap_or(PRESETS[0].1)),
            AccentFrom::Chosen => Some(parse_hex(&s.accent_color).unwrap_or(PRESETS[0].1)),
        };
        let header = match s.header_tint {
            HeaderTint::Artwork => None,
            // (With the accent from the artwork, that is the artwork's tint.)
            HeaderTint::Accent => base.map(tint_of),
            HeaderTint::Neutral => Some(NEUTRAL),
        };
        Theme { accent: base.map(accent_of), header, background: s.background }
    }

    /// Page headers take the artwork's colours (and the blurred cover behind them).
    pub fn artwork_headers(&self) -> bool {
        self.header.is_none()
    }

    /// What applies to the whole window.
    pub fn root_css(&self) -> String {
        let mut vars = String::new();
        let mut set = |name: &str, value: &str| vars.push_str(&format!(" --sn-{name}: {value};"));
        for (name, value) in BACKGROUND_VARS.iter().zip(background(self.background)) {
            set(name, value);
        }
        if let Some(c) = self.accent {
            set("accent", &Palette::hex(c));
        }
        if let Some(c) = self.header {
            set("tint", &Palette::hex(c));
        }
        format!(":root {{{vars} }}\n")
    }

    /// The rules of picture number `id`: `.pal-N` for what shows the picture itself (tiles, mix
    /// covers, the lyrics), `.hpal-N` for page headers and the player bar.
    pub fn palette_css(&self, id: usize, p: &Palette) -> String {
        let accent = match self.accent {
            Some(_) => String::new(), // the window's
            None => format!(" --sn-accent: {};", Palette::hex(p.accent)),
        };
        let (own, header) = (Palette::hex(p.tint), Palette::hex(self.header.unwrap_or(p.tint)));
        format!(".pal-{id} {{ --sn-tint: {own};{accent} }}\n.hpal-{id} {{ --sn-tint: {header};{accent} }}\n")
    }
}

/// The background's variables (`--sn-…`), and each one's colour per choice.
const BACKGROUND_VARS: [&str; 8] = ["bg", "sidebar", "panel", "bar", "dialog", "menu", "float", "float-hover"];

fn background(b: Background) -> [&'static str; 8] {
    match b {
        Background::NearBlack => ["#0b0b0c", "#0e0e10", "#111113", "#101012", "#17171a", "#1b1b1f", "#2b2b31", "#36363d"],
        Background::Black => ["#000000", "#060607", "#09090a", "#080809", "#121214", "#161619", "#26262b", "#313138"],
        Background::Grey => ["#1c1c1f", "#212125", "#242428", "#232327", "#29292e", "#2e2e33", "#3a3a41", "#46464e"],
    }
}

/// "#9fb4ff" → its three values.
pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii())?;
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([v(0)?, v(2)?, v(4)?])
}

pub fn from_rgba(c: &gdk::RGBA) -> [u8; 3] {
    [c.red(), c.green(), c.blue()].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub fn to_rgba(c: [u8; 3]) -> gdk::RGBA {
    let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
    gdk::RGBA::new(r, g, b, 1.0)
}

/// The desktop's accent colour; `None` when this desktop doesn't say.
pub fn desktop_accent() -> Option<[u8; 3]> {
    let m = adw::StyleManager::default();
    m.is_system_supports_accent_colors().then(|| from_rgba(&m.accent_color_rgba()))
}

impl App {
    /// The one accent of the whole app, when it isn't each picture's own.
    pub fn accent(&self) -> Option<[u8; 3]> {
        Theme::new(&self.settings.borrow(), desktop_accent()).accent
    }

    /// Show the appearance the settings ask for.
    pub fn apply_theme(&self) {
        self.palettes.set_theme(Theme::new(&self.settings.borrow(), desktop_accent()));
    }
}

/// The accent follows the desktop's when it changes there.
pub fn follow_desktop(app: &Rc<App>) {
    let a = Rc::downgrade(app);
    adw::StyleManager::default().connect_accent_color_rgba_notify(move |_| {
        if let Some(app) = a.upgrade() {
            app.apply_theme();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: [f32; 3]) -> f32 {
        let [r, g, b] = c.map(|v| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn unit(c: [u8; 3]) -> [f32; 3] {
        c.map(|v| f32::from(v) / 255.0)
    }

    const INK: [u8; 3] = [0x0b, 0x0b, 0x0c];
    /// Colours a hand can pick: dark, garish, without any hue.
    const PICKED: [[u8; 3]; 10] =
        [[0, 0, 0], [255, 255, 255], [128, 128, 128], [0, 0, 255], [255, 0, 0], [0, 255, 0], [255, 255, 0], [60, 0, 90], [0x35, 0x84, 0xe4], [20, 30, 20]];

    #[test]
    fn any_accent_stays_readable_on_every_background() {
        let darkest = |b| background(b).map(|c| parse_hex(c).unwrap());
        for c in PICKED.into_iter().chain(PRESETS.map(|p| p.1)) {
            let a = accent_of(c);
            assert!(contrast(unit(a), unit(INK)) >= 7.0, "dark text on {a:?} (from {c:?})");
            for b in [Background::NearBlack, Background::Black, Background::Grey] {
                // (bg, sidebar, panel, bar, dialog, menu: where it is text.)
                for bg in &darkest(b)[..6] {
                    assert!(contrast(unit(a), unit(*bg)) >= 4.5, "{a:?} as text on {bg:?}");
                }
            }
            assert!(contrast([1.0; 3], unit(tint_of(c))) >= 7.0, "white on the header tint of {c:?}");
        }
    }

    #[test]
    fn grey_text_keeps_its_contrast_on_every_background() {
        for b in [Background::NearBlack, Background::Black, Background::Grey] {
            for bg in &background(b)[..4] {
                let bg = unit(parse_hex(bg).unwrap());
                let over = |alpha: f32| bg.map(|v| v + (1.0 - v) * alpha);
                assert!(contrast(over(0.62), bg) >= 4.5, "--sn-text-2 on {bg:?}");
                assert!(contrast(over(0.40), bg) >= 3.0, "--sn-text-3 on {bg:?}");
            }
        }
    }

    #[test]
    fn a_hand_picked_colour_keeps_its_hue_and_a_preset_hardly_changes() {
        for (name, c) in PRESETS {
            let a = accent_of(c);
            assert!(a.iter().zip(c).all(|(x, y)| x.abs_diff(y) <= 3), "{name}: {c:?} became {a:?}");
        }
        let [r, g, b] = accent_of([0, 0, 120]);
        assert!(b > r && b > g, "a dark blue stays blue");
        let [r, g, b] = accent_of([128, 128, 128]);
        assert!(r.abs_diff(g) <= 2 && g.abs_diff(b) <= 2, "grey stays grey");
    }

    #[test]
    fn the_settings_decide_which_colours_the_artwork_gives() {
        let p = Palette { tint: [1, 2, 3], accent: [4, 5, 6] };
        let mut s = Settings::default();
        let css = |s: &Settings, desktop| {
            let t = Theme::new(s, desktop);
            (t.root_css(), t.palette_css(7, &p))
        };
        // As before there was a choice: every picture's own colours.
        let (root, pal) = css(&s, None);
        assert!(root.contains("--sn-bg: #0b0b0c;") && !root.contains("accent") && !root.contains("tint"), "{root}");
        assert_eq!(pal, ".pal-7 { --sn-tint: #010203; --sn-accent: #040506; }\n.hpal-7 { --sn-tint: #010203; --sn-accent: #040506; }\n");
        // A chosen accent: the artwork keeps tinting headers and tiles.
        s.accent_from = AccentFrom::Chosen;
        s.accent_color = "#5fd0c0".into();
        let (root, pal) = css(&s, None);
        assert!(root.contains(&format!("--sn-accent: {};", Palette::hex(accent_of([0x5f, 0xd0, 0xc0])))), "{root}");
        assert_eq!(pal, ".pal-7 { --sn-tint: #010203; }\n.hpal-7 { --sn-tint: #010203; }\n");
        // Headers in the accent's colour; tiles still show their picture's.
        s.header_tint = HeaderTint::Accent;
        let tint = Palette::hex(tint_of([0x5f, 0xd0, 0xc0]));
        assert_eq!(css(&s, None).1, format!(".pal-7 {{ --sn-tint: #010203; }}\n.hpal-7 {{ --sn-tint: {tint}; }}\n"));
        // The desktop's accent, and Vinile's own where there is none; a broken colour too.
        s.accent_from = AccentFrom::Desktop;
        assert!(css(&s, Some([0x35, 0x84, 0xe4])).0.contains(&Palette::hex(accent_of([0x35, 0x84, 0xe4]))));
        assert!(css(&s, None).0.contains(&Palette::hex(accent_of(PRESETS[0].1))));
        s.accent_from = AccentFrom::Chosen;
        s.accent_color = "#é0c0c".into();
        assert!(css(&s, None).0.contains(&Palette::hex(accent_of(PRESETS[0].1))));
        // Headers from an accent that comes from the artwork: the artwork's.
        s.accent_from = AccentFrom::Artwork;
        assert!(Theme::new(&s, None).artwork_headers());
        s.header_tint = HeaderTint::Neutral;
        s.background = Background::Black;
        let (root, pal) = css(&s, None);
        assert!(root.contains("--sn-bg: #000000;") && root.contains("--sn-tint: #23232b;"), "{root}");
        assert!(pal.contains(".hpal-7 { --sn-tint: #23232b; --sn-accent: #040506; }"), "{pal}");
    }

    /// `style.css` shows these before the theme is applied, and lists every variable.
    #[test]
    fn the_stylesheet_starts_with_the_same_background() {
        let css = include_str!("style.css");
        for (name, value) in BACKGROUND_VARS.iter().zip(background(Background::NearBlack)) {
            assert!(css.contains(&format!("  --sn-{name}: {value};")), "--sn-{name}");
        }
        assert!(css.contains(&format!("  --sn-tint: {};", Palette::hex(NEUTRAL))));
        assert!(css.contains(&format!("  --sn-accent: {};", Palette::hex(PRESETS[0].1))));
    }
}
