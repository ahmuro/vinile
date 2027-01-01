//! Laying out and drawing a card. In three steps, because text needs the main thread and the
//! pictures shouldn't keep it: [`Scene::new`] places everything (main thread), [`Job::paint`]
//! makes the pictures (any thread: covers read, records and background worked out), and
//! [`Scene::draw`] puts them together (main thread).
//!
//! The background is made last, knowing where the text lies: it stays dark there.

use std::path::PathBuf;

use gtk::prelude::*;
use gtk::{gdk, graphene, gsk, pango};
use image::{RgbaImage, imageops};

use super::vinyl::{self, Lamp, Quiet, Record};
use crate::art::texture;
use crate::widgets::{fmt_count, plural};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Summary,
    Artists,
    Songs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Tall,
    Square,
}

impl Shape {
    pub fn size(self) -> (u32, u32) {
        match self {
            Shape::Tall => (1080, 1920),
            Shape::Square => (1080, 1080),
        }
    }
}

/// Where a picture comes from: the first of these that can be read.
#[derive(Debug, Clone, Default)]
pub struct Source {
    /// A music file, for the full-size cover in it (only read).
    pub track: Option<PathBuf>,
    /// A picture in the artwork cache.
    pub file: Option<PathBuf>,
}

impl Source {
    /// The picture, cut square.
    fn load(&self) -> Option<RgbaImage> {
        let of_track = || vinile_library::tags::cover(self.track.as_ref()?).and_then(|b| vinile_library::artwork::decode(&b).ok());
        let img = of_track().or_else(|| vinile_library::artwork::open(self.file.as_ref()?).ok())?;
        let side = img.width().min(img.height());
        (side > 0).then(|| img.crop_imm((img.width() - side) / 2, (img.height() - side) / 2, side, side).to_rgba8())
    }
}

/// One of the top artists or songs.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    /// A song's artist.
    pub artist: String,
    pub plays: i64,
    pub picture: Source,
}

/// What a card tells.
#[derive(Debug, Clone)]
pub struct Content {
    /// "My last 12 months".
    pub title: String,
    /// "Jan – Dec 2026".
    pub dates: String,
    pub artists: Vec<Entry>,
    pub songs: Vec<Entry>,
    pub minutes: i64,
    pub plays: i64,
    pub different_songs: i64,
    pub different_artists: i64,
    pub genre: Option<String>,
}

/// Where the card's colour comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    /// The picture of number 1 (this colour when there is none).
    Picture { fallback: [u8; 3] },
    Given([u8; 3]),
}

// ------------------------------------------------------------------------------- the pictures

/// One of the top artists (`true`) or songs (`false`), by its place.
type Who = (bool, usize);

#[derive(Debug, Clone, Copy)]
enum Picture {
    /// A cover, this many pixels a side.
    Cover(Who, f32),
    /// A record: its size, whose picture is its label (else a plain one), the label's share,
    /// where its light comes from, and its own grooves.
    Disc { px: f32, label: Option<Who>, share: f32, angle: f32, seed: u32 },
}

/// The work for a thread.
pub struct Job {
    size: (u32, u32),
    pictures: Vec<Picture>,
    artists: Vec<Source>,
    songs: Vec<Source>,
    /// Whose picture gives the colour.
    first: Who,
    colour: Colour,
    record: Record,
    angle: f32,
    texts: Vec<[f32; 4]>,
}

pub struct Painted {
    pub accent: [u8; 3],
    background: RgbaImage,
    /// As the job's `pictures`.
    pictures: Vec<RgbaImage>,
}

impl Job {
    pub fn paint(&self) -> Painted {
        // Each picture is read once, all at the same time.
        let mut wanted: Vec<Who> = vec![self.first];
        for p in &self.pictures {
            if let Picture::Cover(w, _) | Picture::Disc { label: Some(w), .. } = p
                && !wanted.contains(w)
            {
                wanted.push(*w);
            }
        }
        let source = |(artist, i): Who| if artist { self.artists.get(i) } else { self.songs.get(i) };
        let loaded: Vec<Option<RgbaImage>> = std::thread::scope(|s| {
            let threads: Vec<_> = wanted.iter().map(|&w| s.spawn(move || source(w)?.load())).collect();
            // (A file that breaks its decoder is a file without a picture.)
            threads.into_iter().map(|t| t.join().unwrap_or(None)).collect()
        });
        let of = |w: Who| wanted.iter().position(|x| *x == w).and_then(|i| loaded[i].as_ref());

        let accent = match self.colour {
            Colour::Given(c) => c,
            Colour::Picture { fallback } => {
                of(self.first).map_or(fallback, |p| crate::palette::extract(&image::DynamicImage::ImageRgba8(p.clone()).to_rgb8()).accent)
            }
        };
        let pictures = self
            .pictures
            .iter()
            .map(|p| match *p {
                Picture::Cover(w, px) => match of(w) {
                    Some(i) => imageops::resize(i, px as u32, px as u32, imageops::FilterType::Lanczos3),
                    None => vinyl::plain_sleeve(px as u32, accent),
                },
                Picture::Disc { px, label, share, angle, seed } => {
                    // Nearly black, with a soft shine on both sides.
                    let lamp = Lamp { angle, dist: 1.5, height: 0.9, power: 0.72, tight: 46.0, fan: 6.0, colour: 0.28 };
                    let other = Lamp { angle: angle + 180.0, power: 0.50, ..lamp };
                    vinyl::disc(px as u32, share, label.and_then(of), &[lamp, other], accent, seed)
                }
            })
            .collect();
        let lamp = Lamp { angle: self.angle, dist: 0.85, height: 0.60, power: 1.15, tight: 95.0, fan: 5.5, colour: 1.0 };
        let other = Lamp { angle: self.angle + 168.0, dist: 1.4, height: 0.8, power: 0.30, tight: 80.0, fan: 5.0, colour: 1.0 };
        let (w, h) = self.size;
        let background = vinyl::backdrop(w, h, self.record, &[lamp, other], accent, &Quiet::new(w, h, &self.texts));
        Painted { accent, background, pictures }
    }
}

// ------------------------------------------------------------------------------- the layout

const WHITE: [u8; 3] = [0xf6, 0xf5, 0xf3];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Ink {
    White,
    Soft,
    Accent,
}

impl Ink {
    fn rgba(self, accent: [u8; 3]) -> gdk::RGBA {
        match self {
            Ink::White => crate::theme::to_rgba(WHITE),
            Ink::Soft => crate::theme::to_rgba(WHITE).with_alpha(0.62),
            Ink::Accent => crate::theme::to_rgba(accent),
        }
    }
}

#[derive(Clone, Copy)]
struct Style {
    size: f32,
    weight: i32,
    ink: Ink,
    /// Letter spacing, as a share of the size.
    spacing: f32,
}

fn big(ink: Ink, size: f32) -> Style {
    Style { size, weight: 900, ink, spacing: -0.032 }
}
fn strong(ink: Ink, size: f32) -> Style {
    Style { size, weight: 750, ink, spacing: -0.015 }
}
fn soft(size: f32) -> Style {
    Style { size, weight: 500, ink: Ink::Soft, spacing: -0.005 }
}
fn tag(size: f32) -> Style {
    Style { size, weight: 650, ink: Ink::Accent, spacing: -0.005 }
}

/// What lies on the background, from back to front.
enum Item {
    /// The job's picture number…, its left and top.
    Cover(usize, f32, f32, f32),
    Disc(usize, f32, f32, f32),
    Icon(f32, f32, f32),
    Text(pango::Layout, f32, f32, Ink),
}

/// A card laid out, waiting for its pictures.
pub struct Scene {
    ctx: pango::Context,
    size: (u32, u32),
    items: Vec<Item>,
    pictures: Vec<Picture>,
    texts: Vec<[f32; 4]>,
}

/// A longer name shrinks down to this much of its size, then is cut.
const SHRINK: f32 = 0.72;
/// The names of a list shrink together, to this much at most.
const SHRINK_LIST: f32 = 0.84;

impl Scene {
    /// Lay a card out. `fonts`: the window's.
    pub fn new(fonts: &pango::FontMap, c: &Content, kind: Kind, shape: Shape, colour: Colour) -> (Scene, Job) {
        let ctx = fonts.create_context();
        // The same letters at the same places whatever the screen.
        ctx.set_round_glyph_positions(false);
        let size = shape.size();
        let mut s = Scene { ctx, size, items: Vec::new(), pictures: Vec::new(), texts: Vec::new() };
        match (kind, shape) {
            (Kind::Summary, Shape::Tall) => s.summary_tall(c),
            (Kind::Summary, Shape::Square) => s.summary_square(c),
            (Kind::Artists, Shape::Tall) => s.artists_tall(c),
            (Kind::Artists, Shape::Square) => s.artists_square(c),
            (Kind::Songs, Shape::Tall) => s.songs_tall(c),
            (Kind::Songs, Shape::Square) => s.songs_square(c),
        }
        s.foot(c);
        // The big record under it all: its centre, its radius, the side its light comes from.
        let (cx, cy, r, angle, seed) = match (kind, shape) {
            (Kind::Summary, Shape::Tall) => (1010.0, 250.0, 1500.0, 146.0, 5),
            (Kind::Artists, Shape::Tall) => (1190.0, 1130.0, 1500.0, 209.0, 9),
            (Kind::Songs, Shape::Tall) => (-260.0, 1420.0, 1900.0, -41.0, 13),
            (Kind::Summary, Shape::Square) => (1010.0, 40.0, 1150.0, 150.0, 5),
            (Kind::Artists, Shape::Square) => (1180.0, -60.0, 1400.0, 141.0, 9),
            (Kind::Songs, Shape::Square) => (1130.0, 150.0, 1200.0, 150.0, 13),
        };
        let sources = |v: &[Entry]| v.iter().map(|e| e.picture.clone()).collect();
        let job = Job {
            size,
            pictures: s.pictures.clone(),
            artists: sources(&c.artists),
            songs: sources(&c.songs),
            first: (kind == Kind::Artists, 0),
            colour,
            record: Record { cx, cy, r, label: 0.0, seed },
            angle,
            texts: s.texts.clone(),
        };
        (s, job)
    }

    fn layout(&self, text: &str, s: Style, size: f32) -> pango::Layout {
        let l = pango::Layout::new(&self.ctx);
        let mut f = pango::FontDescription::new();
        f.set_family("Adwaita Sans, Inter, sans-serif");
        f.set_absolute_size(f64::from(size) * f64::from(pango::SCALE));
        f.set_weight(pango::Weight::__Unknown(s.weight));
        l.set_font_description(Some(&f));
        let a = pango::AttrList::new();
        a.insert(pango::AttrInt::new_letter_spacing((s.spacing * size * pango::SCALE as f32) as i32));
        // Digits of one width, and a rounder "a".
        a.insert(pango::AttrFontFeatures::new("tnum 1, cv11 1"));
        l.set_attributes(Some(&a));
        // (A name in a right-to-left script still starts at the left, like the rest.)
        l.set_auto_dir(false);
        l.set_single_paragraph_mode(true);
        l.set_text(text);
        l
    }

    /// A line of text with its baseline at `y`, at most `max` wide: a longer one shrinks a
    /// little, then is cut. `align`: 0 begins at `x`, 0.5 is centred on it, 1 ends there. Its
    /// width.
    fn text(&mut self, text: &str, x: f32, y: f32, max: f32, align: f32, s: Style) -> f32 {
        let mut size = s.size;
        let mut l = self.layout(text, s, size);
        while l.pixel_size().0 as f32 > max && size * 0.96 > s.size * SHRINK {
            size *= 0.96;
            l = self.layout(text, s, size);
        }
        self.place(l, x, y, max, align, s, size)
    }

    #[allow(clippy::too_many_arguments)]
    fn place(&mut self, l: pango::Layout, x: f32, y: f32, max: f32, align: f32, s: Style, size: f32) -> f32 {
        if l.pixel_size().0 as f32 > max {
            l.set_ellipsize(pango::EllipsizeMode::End);
            l.set_width((max * pango::SCALE as f32) as i32);
        }
        let w = l.pixel_size().0 as f32;
        let left = x - w * align;
        self.texts.push([left, y - size * 0.75, w, size * 0.78]);
        let top = y - l.baseline() as f32 / pango::SCALE as f32;
        self.items.push(Item::Text(l, left, top, s.ink));
        w
    }

    /// A name on its own, which takes two lines when it is too long for one: around `y`, where
    /// the baseline of a single line would be. How much further up and down it reaches then.
    fn name(&mut self, text: &str, x: f32, y: f32, max: f32, s: Style) -> f32 {
        if self.layout(text, s, s.size * SHRINK).pixel_size().0 as f32 <= max {
            self.text(text, x, y, max, 0.0, s);
            return 0.0;
        }
        let size = s.size * 0.76;
        let l = self.layout(text, s, size);
        l.set_width((max * pango::SCALE as f32) as i32);
        l.set_wrap(pango::WrapMode::WordChar);
        // Two lines of their own: as far apart in any script (within one layout, a taller
        // letter would push the second one into the text below).
        let (one, two) = l.line_readonly(1).and_then(|l| text.split_at_checked(l.start_index() as usize)).unwrap_or((text, ""));
        let reach = size * 0.56;
        for (part, y) in [(one.trim_end(), y - reach), (two.trim_start(), y + reach)] {
            self.place(self.layout(part, s, size), x, y, max + 1.0, 0.0, s, size);
        }
        reach
    }

    /// One size for the names of a list: what the longest needs.
    fn fitting<'a>(&self, names: impl Iterator<Item = &'a str>, max: f32, s: Style) -> Style {
        let widest = names.map(|n| self.layout(n, s, s.size).pixel_size().0).max().unwrap_or(0) as f32;
        // (Rounding letters to the size leaves a few pixels' doubt.)
        Style { size: s.size * ((max - 2.0) / widest.max(1.0)).clamp(SHRINK_LIST, 1.0), ..s }
    }

    /// A name of a list, in the list's size: cut when it is still too long.
    fn listed(&mut self, text: &str, x: f32, y: f32, max: f32, s: Style) {
        self.place(self.layout(text, s, s.size), x, y, max, 0.0, s, s.size);
    }

    fn cover(&mut self, song: usize, x: f32, y: f32, side: f32) {
        self.items.push(Item::Cover(self.pictures.len(), x, y, side));
        self.pictures.push(Picture::Cover((false, song), side));
    }

    /// A record around a centre.
    #[allow(clippy::too_many_arguments)]
    fn disc(&mut self, cx: f32, cy: f32, px: f32, label: Option<Who>, share: f32, angle: f32, seed: u32) {
        let px = px.round();
        self.items.push(Item::Disc(self.pictures.len(), cx - px / 2.0, cy - px / 2.0, px));
        self.pictures.push(Picture::Disc { px, label, share, angle, seed });
    }

    /// A song's sleeve, its record sliding out on the right.
    fn sleeve(&mut self, song: usize, x: f32, y: f32, side: f32, out: f32, seed: u32) {
        self.disc(x + side + out, y + side / 2.0, side * 0.955, None, 0.36, -38.0, seed);
        self.cover(song, x, y, side);
    }

    /// A heading and a numbered list under it.
    #[allow(clippy::too_many_arguments)]
    fn list(&mut self, head: &str, e: &[Entry], x: f32, y: f32, w: f32, step: f32, size: f32) {
        self.text(head, x, y, w, 0.0, tag(size * 0.74));
        let (indent, top) = (size * 0.98, e.iter().take(5));
        let names = self.fitting(top.map(|e| e.name.as_str()), w - indent, strong(Ink::White, size));
        for (i, e) in e.iter().take(5).enumerate() {
            let y = y + step * (i as f32 + 1.0) + size * 0.16;
            self.text(&(i + 1).to_string(), x, y, size, 0.0, strong(Ink::Accent, size));
            self.listed(&e.name, x + indent, y, w - indent, names);
        }
    }

    /// The app's icon and name on the left, what the card covers on the right.
    fn foot(&mut self, c: &Content) {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let (m, y, icon) = (72.0, h - 92.0, 76.0);
        self.items.push(Item::Icon(m - 4.0, y - icon / 2.0, icon));
        self.text("Vinile", m + icon + 12.0, y + 15.0, 300.0, 0.0, Style { size: 43.0, weight: 800, ink: Ink::White, spacing: -0.02 });
        self.text(&c.dates, w - m, y + 13.0, w * 0.55, 1.0, Style { size: 36.0, weight: 600, ink: Ink::Accent, spacing: -0.005 });
    }

    fn summary_tall(&mut self, c: &Content) {
        let (m, right, w) = (72.0, 568.0, 440.0);
        self.text(&c.title, m, 190.0, 936.0, 0.0, big(Ink::White, 100.0));
        if !c.songs.is_empty() {
            self.sleeve(0, m, 290.0, 610.0, 30.0, 3);
        }
        self.list("Top artists", &c.artists, m, 1030.0, w, 64.0, 42.0);
        self.list("Top songs", &c.songs, right, 1030.0, w, 64.0, 42.0);
        self.text("Minutes listened", m, 1480.0, w, 0.0, tag(31.0));
        self.text(&count(c.minutes), m, 1582.0, w, 0.0, big(Ink::White, 104.0));
        let (head, value) = c.genre.as_ref().map_or(("Plays", count(c.plays)), |g| ("Top genre", g.clone()));
        self.text(head, right, 1480.0, w, 0.0, tag(31.0));
        self.text(&value, right, 1582.0, w, 0.0, big(Ink::White, 104.0));
        let all = format!("{} of {} by {}", plays(c.plays), plural(c.different_songs as usize, "song", "songs"), plural(c.different_artists as usize, "artist", "artists"));
        self.text(&all, m, 1672.0, 936.0, 0.0, soft(35.0));
    }

    fn summary_square(&mut self, c: &Content) {
        let m = 64.0;
        if !c.songs.is_empty() {
            self.sleeve(0, m, m, 400.0, 24.0, 3);
        }
        let (x, w) = (712.0, 304.0);
        self.text("Minutes listened", x, 120.0, w, 0.0, tag(27.0));
        self.text(&count(c.minutes), x, 196.0, w, 0.0, big(Ink::White, 78.0));
        self.text("Plays", x, 262.0, w, 0.0, tag(27.0));
        self.text(&count(c.plays), x, 324.0, w, 0.0, big(Ink::White, 62.0));
        if let Some(g) = &c.genre {
            self.text("Top genre", x, 390.0, w, 0.0, tag(27.0));
            self.text(g, x, 450.0, w, 0.0, big(Ink::White, 58.0));
        }
        self.list("Top artists", &c.artists, m, 570.0, 456.0, 58.0, 37.0);
        self.list("Top songs", &c.songs, 560.0, 570.0, 456.0, 58.0, 37.0);
    }

    fn artists_tall(&mut self, c: &Content) {
        let m = 72.0;
        self.text("My top artists", m, 190.0, 936.0, 0.0, big(Ink::White, 118.0));
        // Their records (centre, size), number 1 in front.
        let at: &[(f32, f32, f32)] = match c.artists.len() {
            0 | 1 => &[(540.0, 740.0, 800.0)],
            2 => &[(400.0, 660.0, 720.0), (790.0, 1010.0, 480.0)],
            _ => &[(372.0, 640.0, 680.0), (822.0, 480.0, 450.0), (846.0, 884.0, 400.0), (560.0, 1085.0, 350.0), (222.0, 1070.0, 310.0)],
        };
        for (i, &(x, y, s)) in at.iter().enumerate().take(c.artists.len()).rev() {
            self.disc(x, y, s, Some((true, i)), 0.56, -42.0 + i as f32 * 9.0, 20 + i as u32);
        }
        let (left, name_w) = (m + 64.0, 680.0);
        let names = self.fitting(c.artists.iter().take(5).map(|e| e.name.as_str()), name_w, strong(Ink::White, 54.0));
        for (i, e) in c.artists.iter().take(5).enumerate() {
            let y = 1368.0 + i as f32 * 80.0;
            self.text(&(i + 1).to_string(), m, y, 60.0, 0.0, strong(Ink::Accent, 54.0));
            self.text(&plays(e.plays), 1008.0, y, 168.0, 1.0, soft(34.0));
            self.listed(&e.name, left, y, name_w, names);
        }
    }

    fn artists_square(&mut self, c: &Content) {
        self.text("My top artists", 64.0, 142.0, 952.0, 0.0, big(Ink::White, 92.0));
        if !c.artists.is_empty() {
            self.disc(250.0, 560.0, 640.0, Some((true, 0)), 0.56, -42.0, 20);
        }
        for (i, e) in c.artists.iter().take(5).enumerate() {
            let y = 270.0 + i as f32 * 142.0;
            if i == 0 {
                self.text("1", 660.0, y + 34.0, 90.0, 0.5, big(Ink::Accent, 98.0));
            } else {
                self.disc(660.0, y, 128.0, Some((true, i)), 0.60, -42.0, 20 + i as u32);
            }
            let more = self.name(&e.name, 748.0, y + 2.0, 272.0, strong(Ink::White, if i == 0 { 50.0 } else { 40.0 }));
            self.text(&plays(e.plays), 748.0, y + 42.0 + more, 272.0, 0.0, soft(28.0));
        }
    }

    fn songs_tall(&mut self, c: &Content) {
        let m = 72.0;
        self.text("My top songs", m, 190.0, 936.0, 0.0, big(Ink::White, 118.0));
        // Sleeves stepping down in size; larger ones when there are only a few.
        let sides: &[f32] = match c.songs.len() {
            0..=3 => &[400.0, 340.0, 290.0],
            4 => &[380.0, 320.0, 270.0, 230.0],
            _ => &[360.0, 300.0, 255.0, 215.0, 185.0],
        };
        let mut y = 300.0;
        for (i, (e, &s)) in c.songs.iter().zip(sides).enumerate() {
            self.sleeve(i, m, y, s, s * 0.10, 30 + i as u32);
            let x = m + s * 1.575 + 36.0;
            let size = [74.0, 64.0, 60.0, 56.0, 52.0][i];
            let (middle, w) = (y + s / 2.0, 1008.0 - x);
            let more = self.name(&e.name, x, middle + size * 0.42, w, big(Ink::White, size));
            self.text(&(i + 1).to_string(), x, middle - size * 0.66 - more * 0.7, 90.0, 0.0, strong(Ink::Accent, size * 0.72));
            self.text(&e.artist, x, middle + size * 1.16 + more, w, 0.0, soft(size * 0.58));
            y += s + 14.0;
        }
    }

    fn songs_square(&mut self, c: &Content) {
        let m = 64.0;
        self.text("My top songs", m, 136.0, 952.0, 0.0, big(Ink::White, 92.0));
        if let Some(e) = c.songs.first() {
            let (x, y, w) = (728.0, 184.0, 288.0);
            self.sleeve(0, m, y, 400.0, 40.0, 30);
            let more = self.name(&e.name, x, y + 212.0, w, big(Ink::White, 66.0));
            self.text("1", x, y + 126.0 - more * 0.7, 90.0, 0.0, big(Ink::Accent, 88.0));
            self.text(&e.artist, x, y + 262.0 + more, w, 0.0, soft(34.0));
            self.text(&plays(e.plays), x, y + 306.0 + more, w, 0.0, soft(34.0));
        }
        let side = 220.0;
        let names = self.fitting(c.songs.iter().take(5).skip(1).map(|e| e.name.as_str()), side, strong(Ink::White, 26.0));
        for (i, e) in c.songs.iter().enumerate().take(5).skip(1) {
            let x = m + (i - 1) as f32 * 244.0;
            self.cover(i, x, 612.0, side);
            self.text(&(i + 1).to_string(), x, 872.0, 40.0, 0.0, strong(Ink::Accent, 30.0));
            self.listed(&e.name, x, 907.0, side, names);
        }
    }

    // --------------------------------------------------------------------------- drawing

    /// The finished card. `icon`: the app's.
    pub fn draw(&self, p: &Painted, icon: &gdk::Paintable, renderer: &gsk::Renderer) -> Option<gdk::Texture> {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let snap = gtk::Snapshot::new();
        let whole = graphene::Rect::new(0.0, 0.0, w, h);
        snap.append_texture(&texture(&p.background), &whole);
        let shadow = |x: f32, y: f32, s: f32, radius: f32, blur: f32, alpha: f32| {
            let r = gsk::RoundedRect::from_rect(graphene::Rect::new(x, y, s, s), radius);
            snap.append_outset_shadow(&r, &gdk::RGBA::new(0.0, 0.0, 0.0, alpha), 0.0, blur * 0.35, 0.0, blur);
        };
        for i in &self.items {
            match i {
                Item::Cover(n, x, y, s) => {
                    shadow(*x, *y, *s, 4.0, s * 0.12, 0.6);
                    let rect = graphene::Rect::new(*x, *y, *s, *s);
                    let round = gsk::RoundedRect::from_rect(rect, 4.0);
                    snap.push_rounded_clip(&round);
                    snap.append_texture(&texture(&p.pictures[*n]), &rect);
                    snap.pop();
                    snap.append_border(&round, &[1.5; 4], &[gdk::RGBA::new(1.0, 1.0, 1.0, 0.10); 4]);
                }
                Item::Disc(n, x, y, s) => {
                    shadow(*x, *y, *s, s / 2.0, s * 0.10, 0.65);
                    snap.append_texture(&texture(&p.pictures[*n]), &graphene::Rect::new(*x, *y, *s, *s));
                }
                Item::Icon(x, y, s) => {
                    snap.save();
                    snap.translate(&graphene::Point::new(*x, *y));
                    icon.snapshot(&snap, f64::from(*s), f64::from(*s));
                    snap.restore();
                }
                Item::Text(l, x, y, ink) => {
                    snap.save();
                    snap.translate(&graphene::Point::new(*x, *y));
                    snap.append_layout(l, &ink.rgba(p.accent));
                    snap.restore();
                }
            }
        }
        let drawn = renderer.render_texture(snap.to_node()?, Some(&whole));
        // Into memory: what the renderer hands back belongs to the graphics card.
        let mut d = gdk::TextureDownloader::new(&drawn);
        d.set_format(gdk::MemoryFormat::R8g8b8);
        let (bytes, stride) = d.download_bytes();
        Some(gdk::MemoryTexture::new(drawn.width(), drawn.height(), gdk::MemoryFormat::R8g8b8, &bytes, stride).upcast())
    }

    /// Checks: the least contrast (WCAG) of a text with the brightest 5 % of the background
    /// behind it, and that text.
    pub fn least_contrast(&self, p: &Painted) -> (f32, String) {
        let light = |c: [u8; 3]| vinyl::luminance(vinyl::linear(c));
        let texts = self.items.iter().filter_map(|i| if let Item::Text(l, _, _, ink) = i { Some((l, ink)) } else { None });
        let (w, h) = p.background.dimensions();
        texts
            .zip(&self.texts)
            .map(|((l, ink), [x, y, tw, th])| {
                let mut under: Vec<[u8; 3]> = Vec::new();
                for y in (*y as u32)..((y + th) as u32).min(h) {
                    for x in (*x as u32)..((x + tw) as u32).min(w) {
                        let q = p.background.get_pixel(x, y).0;
                        under.push([q[0], q[1], q[2]]);
                    }
                }
                under.sort_by(|a, b| light(*a).total_cmp(&light(*b)));
                let b = under.get(under.len() * 95 / 100).copied().unwrap_or([255; 3]);
                let c = ink.rgba(p.accent);
                let over = crate::theme::from_rgba(&c);
                let mixed = [0, 1, 2].map(|i| (f32::from(over[i]) * c.alpha() + f32::from(b[i]) * (1.0 - c.alpha())).round() as u8);
                ((light(mixed) + 0.05) / (light(b) + 0.05), l.text().to_string())
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or((0.0, String::new()))
    }

    /// Checks: every text lies inside the card, and none over another (with what hangs below
    /// its line, a quarter more than the letters' height).
    pub fn texts_in_place(&self) -> bool {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let inside = |[x, y, tw, th]: &[f32; 4]| *x >= 40.0 && *y >= 0.0 && x + tw <= w - 40.0 && y + th <= h;
        let apart = |a: &[f32; 4], b: &[f32; 4]| a[0] + a[2] <= b[0] || b[0] + b[2] <= a[0] || a[1] + a[3] * 1.25 <= b[1] || b[1] + b[3] * 1.25 <= a[1];
        self.texts.iter().enumerate().all(|(i, a)| inside(a) && self.texts[i + 1..].iter().all(|b| apart(a, b)))
    }
}

fn count(n: i64) -> String {
    fmt_count(n.max(0) as usize)
}

fn plays(n: i64) -> String {
    plural(n.max(0) as usize, "play", "plays")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_cut_square_and_has_a_second_source() {
        let dir = std::env::temp_dir().join(format!("vinile-draw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Wide, as some artists' pictures are: red in the middle, blue at the sides.
        let wide = RgbaImage::from_fn(300, 100, |x, _| image::Rgba(if (100..200).contains(&x) { [200, 0, 0, 255] } else { [0, 0, 200, 255] }));
        let file = dir.join("artist.png");
        wide.save(&file).unwrap();
        let notes = dir.join("not music.mp3");
        std::fs::write(&notes, b"nothing to hear").unwrap();
        let p = Source { track: Some(notes.clone()), file: Some(file) }.load().unwrap();
        assert_eq!(p.dimensions(), (100, 100));
        assert!(p.pixels().all(|p| p.0[0] == 200));
        assert!(Source { track: Some(notes), file: Some(dir.join("gone.jpg")) }.load().is_none());
        assert!(Source::default().load().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
