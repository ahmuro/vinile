//! The cover view: the playing album's cover, large, floating on its own colours. It turns a
//! little toward the pointer and flips over (click it, or F) to a sleeve back made from the
//! album's details, on a back drawn to match the front: its colour, paper grain, a faint ring.
//!
//! Lean on purpose: each side is one texture or a few labels, placed with a 3D transform that
//! GTK's renderer draws (and picks through: the tracks on the back are clickable). Nothing is
//! redrawn while the card is still; the tilt's tick callback stops once it settles, and with
//! animations off there is no tilt and the flip is instant. The full-size cover is read from
//! the audio file (only read) off the main thread; the cached 640 px one shows meanwhile.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use image::{RgbaImage, imageops};

use crate::app::App;

/// Most the card turns toward the pointer (degrees).
const TILT: f32 = 7.0;
/// The full-size cover is kept at most this big (pixels a side).
const FRONT_MAX: u32 = 1600;
/// The sleeve back's texture (pixels a side).
const BACK_PX: u32 = 1024;
/// Room under the card for its caption and buttons (in a narrow window).
const BELOW: f32 = 96.0;
/// Beside the card: the gap to its label, the room kept at the window's sides, and above and
/// below the card.
const GAP: f32 = 36.0;
const EDGE: f32 = 32.0;
const MARGIN_Y: f32 = 40.0;
/// Changing album: how far a sleeve slides (of its side) and how much it turns (degrees),
/// and how long it takes.
const SLIDE: f32 = 0.8;
const SWAP_TURN: f32 = -38.0;
const SWAP_MS: u32 = 440;

// ------------------------------------------------------------------------------- the front

mod face {
    use super::*;

    #[derive(Default)]
    pub struct Face {
        pub texture: RefCell<Option<gdk::Texture>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Face {
        const NAME: &'static str = "SnSleeveFace";
        type Type = super::Face;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Face {}

    impl WidgetImpl for Face {
        fn measure(&self, _o: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        // Drawn by the view (see `draw_face`): the widget is only where clicks land.
        fn snapshot(&self, _s: &gtk::Snapshot) {}
    }
}

glib::wrapper! {
    pub struct Face(ObjectSubclass<face::Face>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Face {
    fn default() -> Self {
        glib::Object::new()
    }
}

// ------------------------------------------------------------------------------- the view

#[derive(Default)]
pub struct State {
    /// The card's side and centre, as last laid out.
    size: f32,
    center: (f32, f32),
    /// Tilt (around x, around y), now and where it is heading (degrees).
    tilt: (f32, f32),
    aim: (f32, f32),
    last_frame: Option<i64>,
    ticking: bool,
    /// 0 = front, 180 = back.
    flip: f32,
    /// The rectangle inside the card as drawn (x0, y0, x1, y1): its shadow goes around it.
    footprint: Option<[f32; 4]>,
    flipped: bool,
    /// Opening: 0 → 1.
    open: f32,
    tint: [u8; 3],
    /// The back was laid out for this card size.
    back_for: f32,
    back_pending: bool,
    album: Option<i64>,
    /// The track shown when there is no album.
    track: Option<i64>,
    /// The track playing (marked on the back when it is on this album).
    now: Option<i64>,
    /// Showing what plays, and moving on with it (opened from the player bar, or a track on
    /// the back was played); else it stays on the album it was opened on.
    follow: bool,
    /// Loads in flight: only the latest one lands.
    turn: u64,
    ink_light: bool,
    front_px: u32,
    flip_anim: Option<adw::TimedAnimation>,
    open_anim: Option<adw::TimedAnimation>,
    app: Option<Weak<App>>,
    layout: Layout,
    /// Changing album: the old sleeve going out as the new one comes in.
    swap: Option<Swap>,
    /// Each side's place, as last laid out, and which side faces you.
    front_t: Option<gsk::Transform>,
    back_t: Option<gsk::Transform>,
    front_up: bool,
    /// The back's words, drawn into an image when they change, and where they go on it.
    text: Option<(gdk::Texture, graphene::Rect)>,
    text_dirty: bool,
    content: Option<gtk::Widget>,
    /// The track under the pointer on the back (its place there).
    hover: Option<graphene::Rect>,
    /// Light catching each side (front, back): where (0..1 of the side) and how strong (alpha).
    glare: [(f32, f32, f32); 2],
    /// The light on the side facing you, as an image.
    glare_tex: Option<gdk::Texture>,
    /// The size (device pixels) the sides were last made for, and a remake for a new size due.
    sides_px: u32,
    remake_due: bool,
    /// Where the cover comes from (the track's file, the cached copy) and the paper's seed.
    source: Option<(std::path::PathBuf, Option<std::path::PathBuf>, u64)>,
}

/// One layer of a side of the card: an image and where it goes on the card.
type Layer = (gdk::Texture, graphene::Rect);

/// Draws a side of the card, placed by `t`, layer by layer: each a plain image under its own
/// 3D transform, which GTK's renderers draw exactly. Anything more (a clip, a gradient, text,
/// even an image with a chosen filter) they draw through an intermediate image, which they cut
/// short wherever the card is cut: by a redraw of only part of the window (a hovered button
/// beside the card left a wedge-shaped gap across it), or by the window's edge (the old sleeve
/// sliding out smeared). Plain images are sampled as they are, so each is made at about the
/// size it shows at (see `make_sides`).
fn draw_face(s: &gtk::Snapshot, t: &gsk::Transform, layers: &[Layer]) {
    for (tex, r) in layers {
        s.save();
        s.transform(Some(t));
        s.append_texture(tex, r);
        s.restore();
    }
}

/// A plain colour as a 1×1 image (stretched over a rectangle); made once per colour.
fn swatch(c: [u8; 4]) -> gdk::Texture {
    thread_local!(static MADE: RefCell<Vec<([u8; 4], gdk::Texture)>> = const { RefCell::new(Vec::new()) });
    MADE.with_borrow_mut(|made| {
        if let Some((_, t)) = made.iter().find(|(k, _)| *k == c) {
            return t.clone();
        }
        let t = crate::art::texture(&RgbaImage::from_pixel(1, 1, image::Rgba(c)));
        made.push((c, t.clone()));
        t
    })
}

/// The light on a side as an image: white, `a` at (gx, gy) (of the side), fading out over 0.95
/// of the side. Small: it is smooth, and stretched.
fn glare_texture(gx: f32, gy: f32, a: f32) -> Option<gdk::Texture> {
    if a <= 0.004 {
        return None;
    }
    const N: u32 = 48;
    let img = RgbaImage::from_fn(N, N, |x, y| {
        let (u, v) = ((x as f32 + 0.5) / N as f32, (y as f32 + 0.5) / N as f32);
        let d = ((u - gx).powi(2) + (v - gy).powi(2)).sqrt() / 0.95;
        image::Rgba([255, 255, 255, (a * (1.0 - d).max(0.0) * 255.0).round() as u8])
    });
    Some(crate::art::texture(&img))
}

/// Where the caption goes: beside the card's lower corner, or under it (narrow windows).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Layout {
    #[default]
    Beside,
    Below,
}

pub struct Plan {
    pub layout: Layout,
    pub size: f32,
    pub center: (f32, f32),
}

/// The card's size and place in a view `w`×`h`, with a label `label_w` wide beside it: centred
/// and as tall as the window allows; if the label doesn't fit beside a centred card, card and
/// label are centred together; if even that leaves the card smaller than with the caption
/// under it, the caption goes under it.
pub fn plan(w: f32, h: f32, label_w: f32) -> Plan {
    let tall = (h - 2.0 * MARGIN_Y).min(1100.0);
    let centred = tall.min(w - 2.0 * (GAP + label_w + EDGE));
    let shifted = tall.min(w - 2.0 * EDGE - GAP - label_w);
    let below = (w * 0.62).min((h - BELOW) * 0.86).clamp(120.0, 900.0).floor();
    if centred >= shifted * 0.85 && centred >= below {
        let s = centred.floor();
        Plan { layout: Layout::Beside, size: s, center: (w / 2.0, h / 2.0) }
    } else if shifted >= below {
        let s = shifted.floor();
        let left = (w - (s + GAP + label_w)) / 2.0;
        Plan { layout: Layout::Beside, size: s, center: (left + s / 2.0, h / 2.0) }
    } else {
        Plan { layout: Layout::Below, size: below, center: (w / 2.0, ((h - BELOW) / 2.0 + 12.0).max(below / 2.0 + 8.0)) }
    }
}

/// The label's width beside the card: what its buttons need, within reason (its words wrap).
fn label_width(caption: &gtk::Box) -> f32 {
    (caption.measure(gtk::Orientation::Horizontal, -1).0 as f32).clamp(240.0, 340.0)
}

/// The caption's alignment for the layout: a label (left-aligned, words wrap) beside the card,
/// centred lines under it.
fn apply_layout(v: &View) {
    let imp = v.imp();
    let beside = imp.st.borrow().layout == Layout::Beside;
    let (x, align) = if beside { (0.0, gtk::Align::Start) } else { (0.5, gtk::Align::Center) };
    imp.caption.set_halign(align);
    for (l, lines) in [(&imp.title, 3), (&imp.sub, 2)] {
        l.set_xalign(x);
        l.set_wrap(beside);
        l.set_wrap_mode(pango::WrapMode::WordChar);
        l.set_lines(if beside { lines } else { -1 });
        l.set_justify(if beside { gtk::Justification::Left } else { gtk::Justification::Center });
    }
    if let Some(row) = imp.caption.last_child() {
        row.set_halign(align);
    }
    imp.caption.set_spacing(if beside { 6 } else { 4 });
    v.queue_allocate();
}

/// The rectangle inside a card of side `s` placed by `t` (x0, y0, x1, y1): its shadow goes
/// around it, and must stay under the card, which shifts toward its near side as it turns (a
/// shadow is not drawn inside its outline).
fn footprint(t: &gsk::Transform, s: f32) -> [f32; 4] {
    let m = t.to_matrix();
    let c = [(0.0, 0.0), (s, 0.0), (0.0, s), (s, s)].map(|(x, y)| {
        let p = m.transform_vec4(&graphene::Vec4::new(x, y, 0.0, 1.0));
        (p.x() / p.w(), p.y() / p.w())
    });
    let (l, r) = if c[0].0 <= c[1].0 { (0, 1) } else { (1, 0) };
    let (x0, x1) = (c[l].0.max(c[l + 2].0), c[r].0.min(c[r + 2].0));
    let (y0, y1) = (c[0].1.max(c[1].1), c[2].1.min(c[3].1));
    let mid = (x0 + x1) / 2.0;
    [mid - ((x1 - x0) / 2.0).max(1.0), y0, mid + ((x1 - x0) / 2.0).max(1.0), y1.max(y0 + 2.0)]
}

/// Smooth 0 → 1 (clamped).
fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The side of the old sleeve that showed, as it was: its layers.
pub struct Ghost(Vec<Layer>);

/// The layers of a side as it is now. Front: the cover and its light. Back: the paper, its
/// words, the track under the pointer, the wear over the print, and the light. `light`: with
/// the light (the side facing you has it).
fn layers(v: &View, st: &State, front: bool, light: bool) -> Vec<Layer> {
    let imp = v.imp();
    let side = st.size;
    let all = graphene::Rect::new(0.0, 0.0, side, side);
    let mut out: Vec<Layer> = Vec::new();
    if front {
        let tex = imp.front.imp().texture.borrow().clone().unwrap_or_else(|| swatch([41, 41, 46, 255]));
        out.push((tex, all));
    } else {
        let tex = |p: Option<gdk::Paintable>| p.and_then(|p| p.downcast::<gdk::Texture>().ok());
        if let Some(paper) = tex(imp.paper.paintable()) {
            out.push((paper, all));
        }
        if let Some(r) = st.hover {
            let c = if st.ink_light { [255, 255, 255, 26] } else { [20, 18, 16, 20] };
            let r = graphene::Rect::new(r.x() - 4.0, r.y(), r.width() + 8.0, r.height());
            out.push((swatch(c), r));
        }
        if let Some((t, r)) = &st.text {
            out.push((t.clone(), *r));
        }
        if let Some(wear) = tex(imp.wear.paintable()) {
            out.push((wear, all));
        }
    }
    if light && let Some(g) = &st.glare_tex {
        out.push((g.clone(), all));
    }
    out
}

/// Draws the back's words into an image (at the screen's scale), once each time they change:
/// a layer like any other, so the card is images only.
fn render_text(v: &View) {
    let imp = v.imp();
    let content = imp.st.borrow().content.clone();
    let Some(content) = content else { return };
    let (cw, ch) = (content.width(), content.height());
    let (Some(bounds), Some(native)) = (content.compute_bounds(&imp.back), v.native()) else { return };
    let Some(renderer) = native.renderer() else { return };
    if cw <= 0 || ch <= 0 || !content.is_mapped() {
        return; // not laid out yet: next frame
    }
    let k = native.surface().map_or(1.0, |s| s.scale()).max(1.0) as f32;
    // Straight from the widgets (a WidgetPaintable would replay how they were last drawn in a
    // frame, and the view never draws them in one): placed as on the back.
    let snap = gtk::Snapshot::new();
    snap.scale(k, k);
    imp.back.snapshot_child(&content, &snap);
    let (bx, by) = (bounds.x(), bounds.y());
    let text = snap.to_node().map(|node| {
        let gpu = renderer.render_texture(&node, Some(&graphene::Rect::new(bx * k, by * k, cw as f32 * k, ch as f32 * k)));
        // Into memory, like every other layer: the renderer hands back a buffer on the graphics
        // card, which it draws through an intermediate image again (cut short at the window's
        // edge: the old sleeve's words smeared as it slid out).
        let mut d = gdk::TextureDownloader::new(&gpu);
        d.set_format(gdk::MemoryFormat::R8g8b8a8Premultiplied);
        let (bytes, stride) = d.download_bytes();
        let tex: gdk::Texture = gdk::MemoryTexture::new(gpu.width(), gpu.height(), gdk::MemoryFormat::R8g8b8a8Premultiplied, &bytes, stride).upcast();
        (tex, graphene::Rect::new(bx, by, cw as f32, ch as f32))
    });
    let mut st = imp.st.borrow_mut();
    st.text = text;
    st.text_dirty = false;
}

pub struct Swap {
    pub ghost: Option<Ghost>,
    /// +1: the new one comes from the right (Next), -1: from the left (Previous).
    pub dir: f32,
    /// 0 → 1.
    pub p: f32,
    pub tint_from: [u8; 3],
    pub anim: Option<adw::TimedAnimation>,
    ghost_place: Option<gsk::Transform>,
    ghost_print: Option<[f32; 4]>,
}

thread_local! {
    /// The way the player was last sent (Previous: -1), and when: the next album comes from
    /// that side.
    static HEADING: Cell<Option<(f32, std::time::Instant)>> = const { Cell::new(None) };
}

/// The player was asked for the next (+1) or previous (-1) track.
pub fn heading(dir: f32) {
    HEADING.with(|h| h.set(Some((dir, std::time::Instant::now()))));
}

fn take_heading() -> f32 {
    HEADING.with(|h| h.take()).filter(|(_, at)| at.elapsed().as_secs_f32() < 3.0).map_or(1.0, |(d, _)| d)
}

mod view {
    use super::*;

    #[derive(Default)]
    pub struct View {
        pub front: super::Face,
        pub back: gtk::Overlay,
        pub paper: gtk::Picture,
        /// Grain and wear over the print (ink sits in the paper, rubbed where the record was).
        pub wear: gtk::Picture,
        pub go: RefCell<Option<gtk::Button>>,
        pub caption: gtk::Box,
        pub title: gtk::Label,
        pub sub: gtk::Label,
        pub st: RefCell<State>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for View {
        const NAME: &'static str = "SnCoverView";
        type Type = super::View;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("sn-coverview");
        }
    }

    impl ObjectImpl for View {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            self.front.set_parent(&*obj);
            self.paper.set_content_fit(gtk::ContentFit::Fill);
            self.paper.set_can_shrink(true);
            self.back.set_child(Some(&self.paper));
            self.wear.set_content_fit(gtk::ContentFit::Fill);
            self.wear.set_can_shrink(true);
            self.wear.set_can_target(false);
            self.back.add_css_class("sn-sleeve");
            self.back.set_overflow(gtk::Overflow::Hidden);
            self.back.set_parent(&*obj);
            self.caption.set_parent(&*obj);
        }

        fn dispose(&self) {
            self.front.unparent();
            self.back.unparent();
            self.caption.unparent();
        }
    }

    impl WidgetImpl for View {
        fn measure(&self, _o: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let (w, h) = (width as f32, height as f32);
            let label_w = super::label_width(&self.caption);
            let plan = super::plan(w, h, label_w);
            let mut st = self.st.borrow_mut();
            let (s, (cx, cy)) = (plan.size, plan.center);
            st.size = s;
            st.center = (cx, cy);
            if st.layout != plan.layout {
                // Alignment and wrapping change with it: not while laying out.
                st.layout = plan.layout;
                let w = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(v) = w.upgrade() {
                        super::apply_layout(&v);
                    }
                });
            }
            let o = st.open;
            let dy = (1.0 - o) * 24.0;
            // A little lift while it turns over.
            let k = (0.94 + 0.06 * o) * (1.0 + 0.035 * st.flip.to_radians().sin().abs());
            let a = st.tilt.1 + st.flip;
            let tx = st.tilt.0;
            let front_up = a.to_radians().cos() >= 0.0;
            // Changing album: the new sleeve comes in from one side as the old one goes out the
            // other, each turned toward the middle (see `swap`).
            let (p, dir) = st.swap.as_ref().map_or((1.0, 0.0), |w| (w.p, w.dir));
            let slide = |x: f32, turn: f32, scale: f32, angle: f32| {
                gsk::Transform::new()
                    .translate(&graphene::Point::new(cx + x, cy + dy))
                    .scale(k * scale, k * scale)
                    .perspective(s * 3.0)
                    .rotate_3d(tx, &graphene::Vec3::x_axis())
                    .rotate_3d(angle + turn, &graphene::Vec3::y_axis())
                    .translate(&graphene::Point::new(-s / 2.0, -s / 2.0))
            };
            let incoming = (dir * (1.0 - p) * SLIDE * s, dir * (1.0 - p) * SWAP_TURN, 1.0 - 0.08 * (1.0 - p));
            let ty = st.tilt.1;
            let place = |extra: f32| slide(incoming.0, incoming.1, incoming.2, a + extra);
            st.footprint = Some(super::footprint(&place(0.0), s));
            if let Some(w) = st.swap.as_mut() {
                let t = slide(-dir * p * SLIDE * s, -dir * p * SWAP_TURN, 1.0 - 0.08 * p, ty);
                w.ghost_print = Some(super::footprint(&t, s));
                w.ghost_place = Some(t);
            }
            // Only the side facing you takes clicks; the back stays mapped, so its words can be
            // drawn into an image whichever side shows.
            self.front.set_child_visible(front_up);
            self.back.set_can_target(!front_up);
            st.front_up = front_up;
            st.front_t = Some(place(0.0));
            st.back_t = Some(place(180.0));
            self.front.allocate(s as i32, s as i32, -1, st.front_t.clone());
            self.back.allocate(s as i32, s as i32, -1, st.back_t.clone());
            match plan.layout {
                super::Layout::Beside => {
                    // Beside the card's lower corner, its bottom in line with the card's.
                    let lw = label_w as i32;
                    let ch = self.caption.measure(gtk::Orientation::Vertical, lw).1;
                    let x = cx + s / 2.0 + GAP;
                    let y = cy + s / 2.0 - ch as f32 + dy;
                    self.caption.allocate(lw, ch, -1, Some(gsk::Transform::new().translate(&graphene::Point::new(x, y))));
                }
                super::Layout::Below => {
                    let ch = self.caption.preferred_size().1.height();
                    self.caption.allocate(width, ch, -1, Some(gsk::Transform::new().translate(&graphene::Point::new(0.0, cy + s / 2.0 + 22.0 + dy))));
                }
            }
            // The sides are made for the size they show at: made again when it changes enough
            // (once it settles).
            let px = super::device_px(&self.obj(), s);
            if st.sides_px > 0 && !st.remake_due && super::sides_differ(st.sides_px, px, st.front_px) {
                st.remake_due = true;
                let w = self.obj().downgrade();
                glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
                    if let Some(v) = w.upgrade() {
                        v.imp().st.borrow_mut().remake_due = false;
                        super::remake_sides(&v);
                    }
                });
            }
            // The back's words are sized for the card: laid out again when it changes size.
            if (st.back_for - s).abs() >= 1.0 && !st.back_pending {
                st.back_pending = true;
                let w = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(v) = w.upgrade() {
                        v.imp().st.borrow_mut().back_pending = false;
                        super::build_back(&v);
                    }
                });
            }
        }

        fn snapshot(&self, s: &gtk::Snapshot) {
            let obj = self.obj();
            if self.st.borrow().text_dirty {
                super::render_text(&obj);
            }
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let st = self.st.borrow();
            let full = graphene::Rect::new(0.0, 0.0, w, h);
            // The cover's own colour, deep, around it (no blur: nothing moves back there);
            // changing album, it moves from the old cover's colour to the new one's.
            s.append_color(&gdk::RGBA::new(0.03, 0.03, 0.035, 1.0), &full);
            let p = st.swap.as_ref().map_or(1.0, |w| w.p);
            let from = st.swap.as_ref().map_or(st.tint, |w| w.tint_from);
            let mix = |i: usize| (from[i] as f32 + (st.tint[i] as f32 - from[i] as f32) * p) / 255.0;
            let tint = |a: f32| gdk::RGBA::new(mix(0), mix(1), mix(2), a);
            let (cx, cy) = st.center;
            s.append_radial_gradient(&full, &graphene::Point::new(cx, cy), w * 0.6, h * 0.75, 0.0, 1.0, &[gsk::ColorStop::new(0.0, tint(0.75)), gsk::ColorStop::new(1.0, tint(0.0))]);
            let shadow = |print: Option<[f32; 4]>, alpha: f32| {
                // Under the card as drawn, narrowing as it turns edge-on.
                if let Some([x0, y0, x1, y1]) = print
                    && alpha > 0.01
                {
                    let rect = graphene::Rect::new(x0, y0, x1 - x0, y1 - y0);
                    s.append_outset_shadow(&gsk::RoundedRect::from_rect(rect, 3.0), &gdk::RGBA::new(0.0, 0.0, 0.0, 0.55 * alpha), -st.tilt.1 * 1.4, 18.0 + st.tilt.0 * 1.2, 0.0, 46.0);
                }
            };
            // The sleeve going out (visible most of the way, then gone), under the one coming in.
            let swapping = st.swap.is_some();
            let (ghost_alpha, card_alpha) = (1.0 - super::ease((p - 0.4) / 0.6), super::ease(p * 2.0));
            // Shadows first: the label, on the wall, is not in them.
            if let Some(sw) = st.swap.as_ref() {
                shadow(sw.ghost_print, ghost_alpha);
            }
            shadow(st.footprint, card_alpha);
            // The label is on the wall, behind the sleeves; changing album, the new one's words
            // fade in.
            if swapping {
                s.push_opacity(super::ease(p * 1.25) as f64);
            }
            obj.snapshot_child(&self.caption, s);
            if swapping {
                s.pop();
            }
            if let Some(sw) = st.swap.as_ref()
                && let (Some(ghost), Some(t)) = (&sw.ghost, &sw.ghost_place)
            {
                s.push_opacity(ghost_alpha as f64);
                draw_face(s, t, &ghost.0);
                s.pop();
            }
            // The card: the side facing you.
            let layers = super::layers(&obj, &st, st.front_up, true);
            let t = if st.front_up { st.front_t.clone() } else { st.back_t.clone() };
            drop(st);
            if let Some(t) = t {
                if swapping {
                    s.push_opacity(card_alpha as f64);
                }
                draw_face(s, &t, &layers);
                if swapping {
                    s.pop();
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct View(ObjectSubclass<view::View>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
    /// Where the keyboard focus was when the view opened: it goes back there on close.
    static RETURN_FOCUS: RefCell<Option<glib::WeakRef<gtk::Widget>>> = const { RefCell::new(None) };
}

fn view() -> Option<View> {
    VIEW.with(|v| v.borrow().clone())
}

fn app_of(v: &View) -> Option<Rc<App>> {
    v.imp().st.borrow().app.as_ref().and_then(Weak::upgrade)
}

fn animations() -> bool {
    gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations())
}

/// Open the cover view for what is playing (nothing playing: nothing happens); it moves on
/// with the player.
pub fn open(app: &Rc<App>) {
    let Some(t) = app.player().now_index() else { return };
    show(app, t, true);
}

/// Open the cover view on an album (from its page). It stays on that album while something
/// else plays; playing one of its tracks from the back makes it follow the player.
pub fn open_album(app: &Rc<App>, album: i64) {
    let (first, follow) = {
        let s = app.store();
        let Some(&a) = s.album_ix.get(&album) else { return };
        let Some(&first) = s.albums[a].tracks.first() else { return };
        let playing = app.player().now_index().is_some_and(|t| s.tracks[t].album == Some(a));
        (first, playing)
    };
    show(app, first, follow);
}

fn show(app: &Rc<App>, t: usize, follow: bool) {
    let v = view().unwrap_or_else(|| make(app));
    let Some(overlay) = app.toasts.child().and_downcast::<gtk::Overlay>() else { return };
    if v.parent().is_none() {
        // Over the pages and panels, under the window buttons; the player bar stays usable.
        v.insert_after(&overlay, overlay.child().as_ref());
    }
    {
        let mut st = v.imp().st.borrow_mut();
        st.flipped = false;
        st.flip = 0.0;
        st.tilt = (0.0, 0.0);
        st.aim = (0.0, 0.0);
        st.album = None;
        st.follow = follow;
        let p = plan(overlay.width() as f32, overlay.height() as f32, label_width(&v.imp().caption));
        st.layout = p.layout;
        // So the sides are made for it from the start.
        st.size = p.size;
    }
    apply_layout(&v);
    load(&v, app, t, playing_id(app));
    set_glare(&v);
    v.set_visible(true);
    let before = gtk::prelude::GtkWindowExt::focus(&app.window).filter(|f| !f.is_ancestor(&v) && f != v.upcast_ref::<gtk::Widget>());
    if let Some(f) = before {
        RETURN_FOCUS.with(|r| *r.borrow_mut() = Some(f.downgrade()));
    }
    v.grab_focus();
    animate_open(&v, true);
}

fn playing_id(app: &App) -> Option<i64> {
    let t = app.player().now_index()?;
    Some(app.store().tracks.get(t)?.id)
}

/// The player bar's cover says what a click on it does: open the view, or close it.
fn bar_hint(app: &App, open: bool) {
    let b = &app.player().bar;
    b.cover_hint.set_icon_name(Some(if open { "window-close-symbolic" } else { "view-fullscreen-symbolic" }));
    b.cover.set_tooltip_text(Some(if open { "Close the cover view" } else { "Look at the cover" }));
}

/// A cover that opens the cover view: on hover it dims a little and shows a sign of what a
/// click does. Returns the wrapper and that sign.
pub fn hint_overlay(cover: &gtk::Widget, big: bool) -> (gtk::Overlay, gtk::Image) {
    // Clickable, so a button to a screen reader (and reachable with Tab: see `a11y`).
    let o = gtk::Overlay::builder().accessible_role(gtk::AccessibleRole::Button).build();
    o.add_css_class("sn-cover-hover");
    if big {
        o.add_css_class("big");
    }
    o.set_halign(cover.halign());
    o.set_valign(cover.valign());
    o.set_child(Some(cover));
    let sign = gtk::Image::from_icon_name("view-fullscreen-symbolic");
    sign.add_css_class("sn-cover-hint");
    sign.set_halign(gtk::Align::Center);
    sign.set_valign(gtk::Align::Center);
    sign.set_can_target(false);
    o.add_overlay(&sign);
    cover.set_cursor_from_name(Some("pointer"));
    (o, sign)
}

/// An album page's cover: a click opens the cover view on that album.
pub fn album_opener(app: &Rc<App>, cover: gtk::Widget, album: i64) -> gtk::Widget {
    let (o, _) = hint_overlay(&cover, true);
    cover.set_tooltip_text(Some("Look at the cover"));
    o.set_widget_name("hero-cover");
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_PRIMARY);
    // Not a drag of the window (the header moves it).
    click.connect_pressed(|g, _, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
    });
    let a = Rc::downgrade(app);
    click.connect_released(move |_, _, _, _| {
        if let Some(app) = a.upgrade() {
            open_album(&app, album);
        }
    });
    o.add_controller(click);
    let a = Rc::downgrade(app);
    crate::a11y::clickable(&o, "Look at the cover", move || {
        if let Some(app) = a.upgrade() {
            open_album(&app, album);
        }
    });
    o.upcast()
}

pub fn is_open() -> bool {
    view().is_some_and(|v| v.is_visible() && v.imp().st.borrow().open_anim.as_ref().is_none_or(|a| a.value_to() > 0.5))
}

pub fn close() {
    if let Some(v) = view()
        && v.is_visible()
    {
        animate_open(&v, false);
        // The focus goes back to where it was (the bar's cover, an album's cover).
        let back = RETURN_FOCUS.with(|r| r.borrow_mut().take()).and_then(|w| w.upgrade());
        if v.has_focus()
            && let Some(f) = back
        {
            f.grab_focus();
        }
    }
}

/// Turn the card over (or back).
pub fn flip() {
    let Some(v) = view() else { return };
    let (from, to) = {
        let mut st = v.imp().st.borrow_mut();
        st.flipped = !st.flipped;
        (st.flip, if st.flipped { 180.0 } else { 0.0 })
    };
    let w = v.downgrade();
    let target = adw::CallbackAnimationTarget::new(move |x| {
        if let Some(v) = w.upgrade() {
            v.imp().st.borrow_mut().flip = x as f32;
            set_glare(&v);
            v.queue_allocate();
            v.queue_draw();
        }
    });
    let anim = adw::TimedAnimation::new(&v, from as f64, to, 620, target);
    anim.set_easing(adw::Easing::EaseInOutCubic);
    // The light sweeps across as it turns (see set_glare).
    let w = v.downgrade();
    anim.connect_done(move |_| {
        if let Some(v) = w.upgrade() {
            set_glare(&v);
        }
    });
    v.imp().st.borrow_mut().flip_anim = Some(anim.clone());
    anim.play();
}

/// The player moved on: following it, the view shows the new album (on the same album, its
/// back marks the track); on an album opened from its page, only the mark moves.
pub fn track_changed(app: &Rc<App>) {
    let Some(v) = view().filter(|v| v.is_visible()) else { return };
    let now = playing_id(app);
    let follow = v.imp().st.borrow().follow;
    match app.player().now_index() {
        Some(t) if follow => load(&v, app, t, now),
        _ => {
            v.imp().st.borrow_mut().now = now;
            build_back(&v);
        }
    }
}

fn make(app: &Rc<App>) -> View {
    let v: View = glib::Object::builder().property("accessible-role", gtk::AccessibleRole::Img).build();
    v.set_hexpand(true);
    v.set_vexpand(true);
    v.set_focusable(true);
    crate::a11y::name(&v, "Cover view");
    crate::a11y::describe(&v, "F turns the cover over, Escape closes it");
    v.set_visible(false);
    v.imp().st.borrow_mut().app = Some(Rc::downgrade(app));
    let imp = v.imp();

    // Caption: what it is, and what you can do.
    let c = &imp.caption;
    c.set_orientation(gtk::Orientation::Vertical);
    c.set_spacing(4);
    c.set_halign(gtk::Align::Center);
    imp.title.add_css_class("sn-cv-title");
    imp.title.set_ellipsize(pango::EllipsizeMode::End);
    imp.title.set_max_width_chars(60);
    imp.sub.add_css_class("sn-cv-sub");
    imp.sub.set_ellipsize(pango::EllipsizeMode::End);
    imp.sub.set_max_width_chars(70);
    c.append(&imp.title);
    c.append(&imp.sub);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.set_halign(gtk::Align::Center);
    row.set_margin_top(6);
    let button = |icon: &str, text: &str, tip: &str| {
        let b = gtk::Button::new();
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        inner.append(&gtk::Image::from_icon_name(icon));
        inner.append(&gtk::Label::new(Some(text)));
        b.set_child(Some(&inner));
        b.add_css_class("sn-cv-btn");
        b.set_tooltip_text(Some(tip));
        b.set_focus_on_click(false);
        b
    };
    let turn = button("object-flip-horizontal-symbolic", "Flip", "Turn the sleeve over (F)");
    turn.set_widget_name("cover-flip");
    turn.connect_clicked(|_| flip());
    let go = button("media-optical-symbolic", "Go to Album", "Open the album's page");
    go.set_widget_name("cover-go");
    imp.go.replace(Some(go.clone()));
    let w = v.downgrade();
    go.connect_clicked(move |_| {
        let Some(v) = w.upgrade() else { return };
        let (app, album) = (app_of(&v), v.imp().st.borrow().album);
        close();
        if let (Some(app), Some(a)) = (app, album) {
            app.go(crate::nav::Route::Album(a));
        }
    });
    let shut = button("window-close-symbolic", "Close", "Close (Esc)");
    shut.connect_clicked(|_| close());
    row.append(&turn);
    row.append(&go);
    row.append(&shut);
    c.append(&row);

    // The pointer turns the card a little toward it.
    let motion = gtk::EventControllerMotion::new();
    let w = v.downgrade();
    motion.connect_motion(move |_, x, y| {
        if let Some(v) = w.upgrade() {
            aim_at(&v, Some((x as f32, y as f32)));
        }
    });
    let w = v.downgrade();
    motion.connect_leave(move |_| {
        if let Some(v) = w.upgrade() {
            aim_at(&v, None);
        }
    });
    v.add_controller(motion);

    // A click on the card turns it over; outside it (not on the caption), closes the view.
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_PRIMARY);
    let w = v.downgrade();
    click.connect_released(move |g, _, x, y| {
        let Some(v) = w.upgrade() else { return };
        let imp = v.imp();
        let hit = v.pick(x, y, gtk::PickFlags::DEFAULT);
        let on = |w: &gtk::Widget| hit.as_ref().is_some_and(|h| h == w || h.is_ancestor(w));
        if on(imp.front.upcast_ref()) || on(imp.back.upcast_ref()) {
            g.set_state(gtk::EventSequenceState::Claimed);
            flip();
        } else if !on(imp.caption.upcast_ref()) {
            close();
        }
    });
    v.add_controller(click);

    VIEW.with(|x| *x.borrow_mut() = Some(v.clone()));
    v
}

/// Where the pointer is (`None`: gone): the tilt it asks for, eased toward on each frame.
fn aim_at(v: &View, at: Option<(f32, f32)>) {
    if !animations() {
        return;
    }
    {
        let mut st = v.imp().st.borrow_mut();
        let half = (st.size / 2.0).max(1.0);
        st.aim = match at {
            Some((x, y)) => {
                let nx = ((x - st.center.0) / half).clamp(-1.4, 1.4) / 1.4;
                let ny = ((y - st.center.1) / half).clamp(-1.4, 1.4) / 1.4;
                (-ny * TILT, nx * TILT)
            }
            None => (0.0, 0.0),
        };
        if st.ticking {
            return;
        }
        st.ticking = true;
        st.last_frame = None;
    }
    v.add_tick_callback(|v, clock| {
        let now = clock.frame_time();
        let done = {
            let mut st = v.imp().st.borrow_mut();
            let dt = st.last_frame.map_or(16_000, |l| (now - l).clamp(1_000, 50_000)) as f32 / 1e6;
            st.last_frame = Some(now);
            let f = 1.0 - (-dt / 0.11).exp();
            st.tilt.0 += (st.aim.0 - st.tilt.0) * f;
            st.tilt.1 += (st.aim.1 - st.tilt.1) * f;
            let still = (st.aim.0 - st.tilt.0).abs() < 0.01 && (st.aim.1 - st.tilt.1).abs() < 0.01;
            if still {
                st.tilt = st.aim;
                st.ticking = false;
            }
            still
        };
        set_glare(v);
        v.queue_allocate();
        v.queue_draw();
        if done { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
    });
}

/// Light catches the card on the side turned away from you, front and back alike; as the
/// card turns over, it slides off one side and onto the other.
fn set_glare(v: &View) {
    let imp = v.imp();
    let st = imp.st.borrow();
    let (tx, ty) = st.tilt;
    let k = TILT.to_radians().sin();
    let nx = tx.to_radians().sin() / k;
    // Each side's own turn: the back is the front turned 180° more.
    let side = |extra: f32, strength: f32| {
        let ny = (ty + st.flip + extra).to_radians().sin() / k;
        let mag = (nx * nx + ny * ny).sqrt().min(1.0);
        (0.5 - ny * 0.55, 0.5 + nx * 0.55, strength * mag)
    };
    // Paper, not gloss: a little softer.
    let glare = [side(0.0, 0.12), side(180.0, 0.10)];
    // Only the side facing you needs its light drawn (as laid out: see `size_allocate`).
    let front_up = (ty + st.flip).to_radians().cos() >= 0.0;
    drop(st);
    let (gx, gy, a) = glare[if front_up { 0 } else { 1 }];
    let mut st = imp.st.borrow_mut();
    st.glare = glare;
    st.glare_tex = glare_texture(gx, gy, a);
    drop(st);
    v.queue_draw();
}

fn animate_open(v: &View, opening: bool) {
    if let Some(app) = app_of(v) {
        bar_hint(&app, opening);
    }
    let from = v.imp().st.borrow().open as f64;
    let w = v.downgrade();
    let target = adw::CallbackAnimationTarget::new(move |x| {
        if let Some(v) = w.upgrade() {
            v.imp().st.borrow_mut().open = x as f32;
            v.set_opacity(x);
            v.queue_allocate();
            v.queue_draw();
        }
    });
    let anim = adw::TimedAnimation::new(v, from, if opening { 1.0 } else { 0.0 }, if opening { 260 } else { 170 }, target);
    anim.set_easing(if opening { adw::Easing::EaseOutCubic } else { adw::Easing::EaseInCubic });
    if !opening {
        let w = v.downgrade();
        anim.connect_done(move |_| {
            let Some(v) = w.upgrade() else { return };
            if v.imp().st.borrow().open > 0.0 {
                return; // opened again meanwhile
            }
            v.set_visible(false);
            // Let go of the big textures.
            *v.imp().front.imp().texture.borrow_mut() = None;
            v.imp().paper.set_paintable(None::<&gdk::Paintable>);
            v.imp().wear.set_paintable(None::<&gdk::Paintable>);
            let mut st = v.imp().st.borrow_mut();
            st.album = None;
            st.turn += 1;
            st.swap = None;
            st.text = None;
            st.glare_tex = None;
        });
    }
    v.imp().st.borrow_mut().open_anim = Some(anim.clone());
    anim.play();
}

// ------------------------------------------------------------------------------- content

/// Show track `t`'s album (or the track alone), `now` marked as playing: the cached cover at
/// once, the full-size one and the sleeve's paper when they are made.
fn load(v: &View, app: &Rc<App>, t: usize, now: Option<i64>) {
    let s = app.store();
    let tr = &s.tracks[t];
    let album = tr.album.map(|a| &s.albums[a]);
    let album_id = album.map(|a| a.id);
    let (same, had) = {
        let mut st = v.imp().st.borrow_mut();
        let same = st.album.is_some() && st.album == album_id;
        let had = st.album.is_some();
        st.track = Some(tr.id);
        st.now = now;
        st.album = album_id;
        (same, had)
    };
    // No way to the album's page from that page.
    if let Some(go) = v.imp().go.borrow().as_ref() {
        go.set_visible(album_id.is_some_and(|a| app.route() != crate::nav::Route::Album(a)));
    }
    if same {
        drop(s);
        build_back(v);
        return;
    }
    let imp = v.imp();
    // Another album while in view: the old sleeve goes out as the new one comes in.
    if had && v.is_visible() && imp.st.borrow().open >= 0.99 && animations() {
        start_swap(v);
    }
    let art = album.and_then(|a| a.art.clone()).or_else(|| tr.art.clone());
    let palette = art.as_ref().map(|a| a.palette);
    let turn = {
        let mut st = imp.st.borrow_mut();
        st.turn += 1;
        st.tint = palette.map_or([40, 40, 46], |p| p.tint);
        st.ink_light = true;
        st.front_px = 0;
        st.turn
    };
    *imp.front.imp().texture.borrow_mut() = art.as_ref().map(|a| a.large());
    imp.front.queue_draw();
    // Plain paper in the cover's colour until the real one is made.
    let [r, g, b] = palette.map_or([40, 40, 46], |p| p.tint);
    imp.paper.set_paintable(Some(&crate::art::texture(&RgbaImage::from_pixel(4, 4, image::Rgba([r, g, b, 255])))));
    imp.wear.set_paintable(None::<&gdk::Paintable>);
    match album {
        Some(a) => {
            imp.title.set_text(&a.title);
            let mut sub = a.artist.clone();
            if let Some(y) = a.year {
                sub.push_str(&format!(" · {y}"));
            }
            imp.sub.set_text(&sub);
        }
        None => {
            imp.title.set_text(&tr.title);
            imp.sub.set_text(&tr.artist);
        }
    }
    let path = tr.path.clone();
    let cached = art.as_ref().and_then(|a| a.large_path().map(std::path::Path::to_path_buf));
    let seed = album_id.unwrap_or(tr.id) as u64;
    drop(s);
    imp.st.borrow_mut().source = Some((path, cached, seed));
    build_back(v);
    v.queue_draw();
    make_sides_later(v, turn);
}

/// The card's side, `s` on screen, in device pixels.
fn device_px(v: &View, s: f32) -> u32 {
    let scale = v.native().and_then(|n| n.surface()).map_or(v.scale_factor() as f64, |x| x.scale());
    (s as f64 * scale).ceil().max(0.0) as u32
}

/// Whether sides made for `old` px would look different made for `new` (the cover can't get
/// sharper than its own size, `native`; the paper is made at `BACK_PX`).
fn sides_differ(old: u32, new: u32, native: u32) -> bool {
    let shown = |px: u32| (px.min(if native > 0 { native } else { FRONT_MAX }).min(FRONT_MAX), px.min(BACK_PX));
    let ((f0, b0), (f1, b1)) = (shown(old), shown(new));
    let off = |a: u32, b: u32| (a as f32 / b.max(1) as f32 - 1.0).abs() > 0.06;
    off(f0, f1) || off(b0, b1)
}

/// The card changed size on screen: its sides, made again for it.
fn remake_sides(v: &View) {
    let st = v.imp().st.borrow();
    if st.source.is_none() || !v.is_visible() || !sides_differ(st.sides_px, device_px(v, st.size), st.front_px) {
        return;
    }
    let turn = st.turn;
    drop(st);
    make_sides_later(v, turn);
}

/// Makes the cover's sides (off the main thread) for the card's size now, and puts them in
/// place if the album is still the one shown (`turn`).
fn make_sides_later(v: &View, turn: u64) {
    let imp = v.imp();
    let (px, source) = {
        let mut st = imp.st.borrow_mut();
        let px = device_px(v, st.size);
        st.sides_px = px.max(1);
        (px, st.source.clone())
    };
    let scale = v.native().and_then(|n| n.surface()).map_or(v.scale_factor() as f64, |x| x.scale()) as f32;
    let Some((path, cached, seed)) = source else { return };
    let w = v.downgrade();
    glib::spawn_future_local(async move {
        let made = gtk::gio::spawn_blocking(move || {
            let img = vinile_library::tags::cover(&path)
                .and_then(|b| vinile_library::artwork::decode(&b).ok())
                .or_else(|| cached.and_then(|p| vinile_library::artwork::open(&p).ok()))?;
            Some(make_sides(img, seed, px, scale))
        })
        .await;
        let (Some(v), Ok(Some(sides))) = (w.upgrade(), made) else { return };
        let imp = v.imp();
        if imp.st.borrow().turn != turn {
            return;
        }
        *imp.front.imp().texture.borrow_mut() = Some(crate::art::texture(&sides.front));
        imp.paper.set_paintable(Some(&crate::art::texture(&sides.paper)));
        imp.wear.set_paintable(Some(&premultiplied_texture(&sides.wear)));
        let changed = {
            let mut st = imp.st.borrow_mut();
            st.front_px = sides.native;
            let changed = st.ink_light != sides.ink_light;
            st.ink_light = sides.ink_light;
            changed
        };
        if changed {
            build_back(&v);
        }
        v.queue_draw();
    });
}

/// An image whose colours are already multiplied by their alpha, as a texture.
fn premultiplied_texture(img: &RgbaImage) -> gdk::Texture {
    let bytes = glib::Bytes::from(img.as_raw().as_slice());
    gdk::MemoryTexture::new(img.width() as i32, img.height() as i32, gdk::MemoryFormat::R8g8b8a8Premultiplied, &bytes, img.width() as usize * 4).upcast()
}

/// The old sleeve, as it showed (front or back), starts going out to one side; the new one
/// (laid in by `load`) comes in from the other: Next from the right, Previous from the left.
fn start_swap(v: &View) {
    let imp = v.imp();
    let (ghost, tint_from) = {
        let st = imp.st.borrow();
        // Not the light: the old sleeve turns away from it.
        (Some(Ghost(layers(v, &st, st.front_up, false))), st.tint)
    };
    if let Some(old) = imp.st.borrow_mut().swap.take()
        && let Some(a) = old.anim
    {
        a.pause();
    }
    let w = v.downgrade();
    let target = adw::CallbackAnimationTarget::new(move |x| {
        if let Some(v) = w.upgrade() {
            if let Some(sw) = v.imp().st.borrow_mut().swap.as_mut() {
                sw.p = x as f32;
            }
            v.queue_allocate();
            v.queue_draw();
        }
    });
    let anim = adw::TimedAnimation::new(v, 0.0, 1.0, SWAP_MS, target);
    anim.set_easing(adw::Easing::EaseOutCubic);
    let w = v.downgrade();
    anim.connect_done(move |a| {
        let Some(v) = w.upgrade() else { return };
        let mut st = v.imp().st.borrow_mut();
        if st.swap.as_ref().and_then(|s| s.anim.as_ref()) == Some(a) {
            st.swap = None;
        }
        drop(st);
        v.queue_allocate();
        v.queue_draw();
    });
    imp.st.borrow_mut().swap = Some(Swap { ghost, dir: take_heading(), p: 0.0, tint_from, anim: Some(anim.clone()), ghost_place: None, ghost_print: None });
    anim.play();
}

pub struct Sides {
    pub front: RgbaImage,
    pub paper: RgbaImage,
    /// Laid over the back's print: grain, fibres, worn edges, the ring. Premultiplied alpha.
    pub wear: RgbaImage,
    pub ink_light: bool,
    /// The cover's own size (a side).
    pub native: u32,
}

/// The front (square) and the back's paper, made from the cover for a card `px` device pixels
/// on a side (0: as large as they get): no larger than that, so they are drawn at about their
/// own size, filtered well once here rather than sampled coarsely on every frame. The front is
/// at most `FRONT_MAX` and its own size; the paper is made at `BACK_PX` (its grain is
/// designed for that) and brought down to `px`.
///
/// `scale`: device pixels per point. The card's softly rounded corners and the front's faint
/// light edge are part of the images (drawn as plain images, see `draw_face`).
pub fn make_sides(img: image::DynamicImage, seed: u64, px: u32, scale: f32) -> Sides {
    let (w, h) = (img.width(), img.height());
    let side = w.min(h).max(1);
    let sq = img.crop_imm((w - side) / 2, (h - side) / 2, side, side).to_rgba8();
    let cap = |max: u32| if px == 0 { max } else { px.clamp(64, max) };
    let fpx = cap(FRONT_MAX);
    let front = if side > fpx { imageops::resize(&sq, fpx, fpx, imageops::FilterType::CatmullRom) } else { sq };
    let small = imageops::resize(&front, 64, 64, imageops::FilterType::Triangle);
    let Paper { base: paper, mut wear, ink_light } = paper(&small, seed, BACK_PX);
    // Averaged with its colours weighted by their alpha (a clear pixel's colour counts for nothing).
    for p in wear.pixels_mut() {
        let a = p.0[3] as u32;
        for c in &mut p.0[..3] {
            *c = ((*c as u32 * a + 127) / 255) as u8;
        }
    }
    let bpx = cap(BACK_PX);
    let fit = |i: RgbaImage| if bpx < BACK_PX { imageops::resize(&i, bpx, bpx, imageops::FilterType::Triangle) } else { i };
    let (mut front, mut paper, mut wear) = (front, fit(paper), fit(wear));
    // Image pixels per point of the card as shown.
    let unit = |i: &RgbaImage| if px == 0 { 1.0 } else { i.width() as f32 * scale.max(1.0) / px as f32 };
    let u = unit(&front);
    finish_card(&mut front, u, true, false);
    let u = unit(&paper);
    finish_card(&mut paper, u, false, false);
    finish_card(&mut wear, u, false, true);
    Sides { front, paper, wear, ink_light, native: side }
}

/// The card's corners rounded (2 points) and, with `edge`, a faint light line around it
/// (1 point), in an image `unit` pixels to the point. `premultiplied`: its colours are already
/// multiplied by its alpha.
fn finish_card(img: &mut RgbaImage, unit: f32, edge: bool, premultiplied: bool) {
    let (w, h) = img.dimensions();
    let (r, line) = (2.0 * unit, unit);
    let reach = (r.max(line).ceil() as u32 + 1).min(w / 2).min(h / 2);
    let mut touch = |x: u32, y: u32| {
        // Distance in from the nearest side, and how far round a corner.
        let (fx, fy) = (x.min(w - 1 - x) as f32 + 0.5, y.min(h - 1 - y) as f32 + 0.5);
        let mut cover = 1.0f32;
        if fx < r && fy < r {
            let d = ((r - fx).powi(2) + (r - fy).powi(2)).sqrt();
            cover = (r - d + 0.5).clamp(0.0, 1.0);
        }
        let p = img.get_pixel_mut(x, y);
        if edge {
            let near = (line - fx.min(fy) + 0.5).clamp(0.0, 1.0) * 0.07;
            for c in &mut p.0[..3] {
                *c = (*c as f32 + (255.0 - *c as f32) * near).round() as u8;
            }
        }
        if cover < 1.0 {
            let n = if premultiplied { 4 } else { 1 };
            for c in &mut p.0[4 - n..] {
                *c = (*c as f32 * cover).round() as u8;
            }
        }
    };
    for y in 0..h {
        if y < reach || y >= h - reach {
            (0..w).for_each(|x| touch(x, y));
        } else {
            (0..reach).chain(w - reach..w).for_each(|x| touch(x, y));
        }
    }
}

/// WCAG relative luminance of an sRGB colour (0..1 channels).
fn relative_luminance(c: [f32; 3]) -> f32 {
    let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// A small deterministic random source (the same album always gets the same paper).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

pub struct Paper {
    /// The colour of the front's edges with the light falling across it, and its mottling.
    pub base: RgbaImage,
    /// Grain and fibres, worn edges and a faint ring where the record sat: drawn over the
    /// print, as light (white) or shade (black) with alpha, so the ink sits in the paper.
    pub wear: RgbaImage,
    /// Light ink reads on it (else dark).
    pub ink_light: bool,
}

/// The sleeve back: the colour of the front's edges (where a printed sleeve carries on), a
/// light falling across it, paper grain and fibres, worn edges and a faint ring where the
/// record sat.
pub fn paper(cover: &RgbaImage, seed: u64, px: u32) -> Paper {
    // The edges' colour, a little calmer.
    let (cw, ch) = cover.dimensions();
    let band = (cw.min(ch) / 16).max(1);
    let mut sum = [0f32; 3];
    let mut n = 0f32;
    for (x, y, p) in cover.enumerate_pixels() {
        if x < band || y < band || x >= cw - band || y >= ch - band {
            for (s, v) in sum.iter_mut().zip(p.0) {
                *s += v as f32 / 255.0;
            }
            n += 1.0;
        }
    }
    let mut base = sum.map(|v| v / n.max(1.0));
    let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let l = lum(base);
    base = base.map(|c| c * 0.85 + l * 0.15);
    // Not quite white or black: paper, not a screen.
    let l = lum(base);
    if l > 0.88 {
        base = base.map(|c| c * 0.88 / l);
    } else if l < 0.07 {
        base = base.map(|c| c + (0.07 - l));
    }
    // The ink that reads best on it; if neither reads well (mid tones), the paper moves
    // lighter or darker until that ink does.
    let (light_ink, dark_ink) = (relative_luminance([0.9; 3]), relative_luminance([0.09, 0.08, 0.075]));
    let contrast = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    let ink_light = contrast(light_ink, relative_luminance(base)) >= contrast(relative_luminance(base), dark_ink);
    for _ in 0..12 {
        let p = relative_luminance(base);
        let c = if ink_light { contrast(light_ink, p) } else { contrast(p, dark_ink) };
        if c >= 5.5 {
            break;
        }
        base = base.map(|c| if ink_light { c * 0.93 } else { c + (1.0 - c) * 0.08 });
    }

    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    // Mottling: a coarse random grid, smoothly interpolated.
    const G: usize = 24;
    let grid: Vec<f32> = (0..G * G).map(|_| rng.next() * 2.0 - 1.0).collect();
    let mottle = |x: f32, y: f32| {
        let (gx, gy) = (x * (G - 1) as f32, y * (G - 1) as f32);
        let (x0, y0) = (gx.floor() as usize, gy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(G - 1), (y0 + 1).min(G - 1));
        let (fx, fy) = (gx - x0 as f32, gy - y0 as f32);
        let (fx, fy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
        let a = grid[y0 * G + x0] * (1.0 - fx) + grid[y0 * G + x1] * fx;
        let b = grid[y1 * G + x0] * (1.0 - fx) + grid[y1 * G + x1] * fx;
        a * (1.0 - fy) + b * fy
    };
    let size = px as usize;
    let mut shade = vec![0f32; size * size];
    // Fibres: short faint strokes, mostly along the paper.
    for _ in 0..(size * size / 900) {
        let (x, y) = (rng.next() * size as f32, rng.next() * size as f32);
        let ang = (rng.next() - 0.5) * 0.9;
        let len = 4.0 + rng.next() * 16.0;
        let amp = (rng.next() - 0.45) * 0.05;
        let (dx, dy) = (ang.cos(), ang.sin());
        for i in 0..len as usize {
            let (fx, fy) = ((x + dx * i as f32) as usize, (y + dy * i as f32) as usize);
            if fx < size && fy < size {
                shade[fy * size + fx] += amp;
            }
        }
    }
    let mut out = RgbaImage::new(px, px);
    let mut over = RgbaImage::new(px, px);
    let ring_r = 0.47;
    // On dark paper, grain and wear show as light (fibres and scuffs catch the light); on
    // light paper, as shade. Dark paper gets them added, light paper multiplied.
    let dark = lum(base) < 0.25;
    let wear = if ink_light { 1.0 } else { -1.0 };
    let shift = |g: f32| base.map(|c| if dark { c + g * 0.55 } else { c * (1.0 + g) });
    for (x, y, p) in out.enumerate_pixels_mut() {
        let (u, v) = (x as f32 / px as f32, y as f32 / px as f32);
        let mut g = 0.0;
        // Light from the top left, and mottling: the paper itself.
        g += 0.025 * (1.0 - (u + v));
        g += 0.014 * mottle(u, v);
        let low = shift(g);
        // The rest goes over the print too.
        g += (rng.next() - 0.5) * 0.03;
        g += shade[y as usize * size + x as usize];
        // Edges worn: lighter on dark paper, darker on light.
        let edge = u.min(v).min(1.0 - u).min(1.0 - v);
        if edge < 0.03 {
            g += wear * (0.03 - edge) / 0.03 * 0.06 * (0.6 + 0.4 * mottle(v, u).abs());
        }
        // Ring wear: a band where the record pressed, uneven.
        let d = ((u - 0.5).powi(2) + (v - 0.5).powi(2)).sqrt();
        let band = (-(d - ring_r).powi(2) / (2.0 * 0.006f32.powi(2))).exp();
        g += wear * band * 0.03 * (0.5 + 0.5 * mottle(u * 0.7 + 0.15, v * 0.7 + 0.15)).max(0.0);
        let c = low.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        *p = image::Rgba([c[0], c[1], c[2], 255]);
        // What the rest does to the paper's lightness, as white or black laid over it.
        let (l0, l1) = (lum(low).clamp(0.01, 0.99), lum(shift(g)).clamp(0.0, 1.0));
        let a = if l1 >= l0 { (l1 - l0) / (1.0 - l0) } else { (l0 - l1) / l0 };
        // Capped: on dark paper a speck needs much alpha to darken it a little, and the same
        // alpha would mark light ink heavily.
        let a = (a.clamp(0.0, 0.18) * 255.0).round() as u8;
        // Straight alpha (the texture format is not premultiplied).
        let c = if l1 >= l0 { 255 } else { 0 };
        over.put_pixel(x, y, image::Rgba([c, c, c, a]));
    }
    Paper { base: out, wear: over, ink_light }
}

/// Lay out the back for the card's size: title and artist, the tracks (two columns when
/// many), and a footer with the year, length, quality and who wrote it.
fn build_back(v: &View) {
    let Some(app) = app_of(v) else { return };
    let imp = v.imp();
    let (s, album_id, track, now, ink_light) = {
        let mut st = imp.st.borrow_mut();
        st.back_for = st.size;
        (st.size, st.album, st.track, st.now, st.ink_light)
    };
    if s <= 0.0 {
        return;
    }
    let store = app.store();
    let album = album_id.and_then(|a| store.album_ix.get(&a)).map(|&a| &store.albums[a]);
    let tracks: Vec<usize> = match album {
        Some(a) => a.tracks.clone(),
        None => track.and_then(|t| store.track_ix.get(&t).copied()).into_iter().collect(),
    };
    if tracks.is_empty() {
        return;
    }
    for c in ["ink-light", "ink-dark"] {
        imp.back.remove_css_class(c);
    }
    imp.back.add_css_class(if ink_light { "ink-light" } else { "ink-dark" });
    // Everything but the paper goes.
    while let Some(c) = imp.back.last_child() {
        if c == *imp.paper.upcast_ref::<gtk::Widget>() {
            break;
        }
        imp.back.remove_overlay(&c);
    }

    let margin = (s * 0.075).round();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.set_margin_start(margin as i32);
    content.set_margin_end(margin as i32);
    content.set_margin_top(margin as i32);
    content.set_margin_bottom((margin * 0.85) as i32);
    let sized = |l: &gtk::Label, px: f32, spacing: f32, tnum: bool| {
        let a = pango::AttrList::new();
        a.insert(pango::AttrSize::new_size_absolute((px * pango::SCALE as f32) as i32));
        if spacing > 0.0 {
            a.insert(pango::AttrInt::new_letter_spacing((px * spacing * pango::SCALE as f32) as i32));
        }
        if tnum {
            a.insert(pango::AttrFontFeatures::new("tnum"));
        }
        l.set_attributes(Some(&a));
    };
    let text = |t: &str, class: &str| {
        let l = gtk::Label::new(Some(t));
        l.set_xalign(0.0);
        l.add_css_class(class);
        l
    };

    let first = &store.tracks[tracks[0]];
    let (title, artist) = match album {
        Some(a) => (a.title.clone(), a.artist.clone()),
        None => (first.title.clone(), first.artist.clone()),
    };
    let t = text(&title, "sn-sl-title");
    t.set_wrap(true);
    t.set_lines(2);
    t.set_ellipsize(pango::EllipsizeMode::End);
    sized(&t, s * 0.05, 0.0, false);
    content.append(&t);
    let a = text(&artist.to_uppercase(), "sn-sl-artist");
    a.set_ellipsize(pango::EllipsizeMode::End);
    a.set_margin_top((s * 0.008) as i32);
    sized(&a, s * 0.024, 0.14, false);
    content.append(&a);
    let rule = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    rule.add_css_class("sn-sl-rule");
    rule.set_margin_top((s * 0.035) as i32);
    rule.set_margin_bottom((s * 0.03) as i32);
    content.append(&rule);

    // The track list: as big as fits, two columns past 13 tracks; discs headed.
    let discs = tracks.iter().filter_map(|&t| store.tracks[t].disc_no).max().unwrap_or(1) > 1;
    let mut lines: Vec<Option<usize>> = Vec::new(); // None: a disc heading
    let mut disc = None;
    for &t in &tracks {
        let d = store.tracks[t].disc_no.unwrap_or(1);
        if discs && disc != Some(d) {
            disc = Some(d);
            lines.push(None);
        }
        lines.push(Some(t));
    }
    let cols = if lines.len() > 13 { 2 } else { 1 };
    let room = s - 2.0 * margin - s * 0.24;
    let per_col = lines.len().div_ceil(cols);
    let row_h = (room / per_col as f32).min(s * 0.046);
    let font = (row_h * 0.6).max(s * 0.0125);
    // Past what fits legibly: as many as fit, then how many more.
    let fit = ((room / (font / 0.6)).floor() as usize * cols).max(cols);
    let mut more = 0;
    if lines.len() > fit {
        // One line goes to saying how many more tracks there are.
        more = lines[fit - 1..].iter().flatten().count();
        lines.truncate(fit - 1);
    }
    let list = gtk::Box::new(gtk::Orientation::Horizontal, (s * 0.05) as i32);
    list.set_homogeneous(cols > 1);
    let per_col = (lines.len() + usize::from(more > 0)).div_ceil(cols);
    let mut col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let mut in_col = 0;
    let push_line = |col: &gtk::Box, w: gtk::Widget| {
        w.set_size_request(-1, (font / 0.6) as i32);
        col.append(&w);
    };
    for (i, line) in lines.iter().copied().enumerate() {
        if in_col == per_col {
            list.append(&col);
            col = gtk::Box::new(gtk::Orientation::Vertical, 0);
            in_col = 0;
        }
        in_col += 1;
        match line {
            None => {
                // The disc of the track that follows.
                let d = store.tracks[lines[i..].iter().flatten().next().copied().unwrap_or(tracks[0])].disc_no.unwrap_or(1);
                let h = text(&format!("DISC {d}"), "sn-sl-disc");
                h.set_valign(gtk::Align::End);
                sized(&h, font * 0.78, 0.14, false);
                push_line(&col, h.upcast());
            }
            Some(t) => {
                let tr = &store.tracks[t];
                let row = gtk::Box::new(gtk::Orientation::Horizontal, (font * 0.8) as i32);
                row.add_css_class("sn-sl-row");
                row.set_widget_name(&format!("sleeve-track-{}", tr.id));
                let now = Some(tr.id) == now;
                if now {
                    row.add_css_class("now");
                }
                let num = text(&if now { "▶".to_string() } else { tr.track_no.map(|n| n.to_string()).unwrap_or_default() }, "sn-sl-num");
                // Sized for the sleeve's numbers (not the default font): titles line up.
                num.set_size_request((font * 1.3) as i32, -1);
                num.set_xalign(1.0);
                sized(&num, font * if now { 0.72 } else { 0.9 }, 0.0, true);
                let name = text(&tr.title, "sn-sl-name");
                name.set_hexpand(true);
                name.set_ellipsize(pango::EllipsizeMode::End);
                sized(&name, font, 0.0, false);
                let dur = text(&crate::widgets::fmt_duration(tr.duration), "sn-sl-dur");
                sized(&dur, font * 0.9, 0.0, true);
                row.append(&num);
                row.append(&name);
                row.append(&dur);
                row.set_tooltip_text(Some("Play from here"));
                let (id, w) = (tr.id, v.downgrade());
                let click = gtk::GestureClick::new();
                click.connect_pressed(|g, _, _, _| {
                    g.set_state(gtk::EventSequenceState::Claimed);
                });
                click.connect_released(move |_, _, _, _| {
                    if let Some(v) = w.upgrade() {
                        play_from(&v, id);
                    }
                });
                row.add_controller(click);
                // Under the pointer: a light band behind the words (drawn by the view).
                let hover = gtk::EventControllerMotion::new();
                let w = v.downgrade();
                hover.connect_enter(move |c, _, _| {
                    let Some(v) = w.upgrade() else { return };
                    let r = c.widget().and_then(|row| row.compute_bounds(&v.imp().back));
                    v.imp().st.borrow_mut().hover = r;
                    v.queue_draw();
                });
                let w = v.downgrade();
                hover.connect_leave(move |_| {
                    if let Some(v) = w.upgrade() {
                        v.imp().st.borrow_mut().hover = None;
                        v.queue_draw();
                    }
                });
                row.add_controller(hover);
                row.set_cursor_from_name(Some("pointer"));
                push_line(&col, row.upcast());
            }
        }
    }
    if more > 0 {
        let m = text(&format!("and {more} more"), "sn-sl-more");
        sized(&m, font * 0.85, 0.0, false);
        push_line(&col, m.upcast());
    }
    list.append(&col);
    content.append(&list);

    // Footer: the facts of it, small, at the bottom.
    let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    content.append(&spacer);
    let secs: f64 = tracks.iter().map(|&t| store.tracks[t].duration).sum();
    let mut facts: Vec<String> = Vec::new();
    if let Some(y) = album.and_then(|a| a.year).or(first.year) {
        facts.push(y.to_string());
    }
    if !first.genre_name.is_empty() {
        facts.push(first.genre_name.clone());
    }
    facts.push(crate::widgets::plural(tracks.len(), "track", "tracks"));
    facts.push(format!("{} min", (secs / 60.0).round() as i64));
    if let Some(b) = store.badge(&tracks) {
        facts.push(b);
    }
    let f = text(&facts.join("  ·  ").to_uppercase(), "sn-sl-foot");
    f.set_wrap(true);
    sized(&f, s * 0.019, 0.1, true);
    content.append(&f);
    let ids: Vec<i64> = tracks.iter().map(|&t| store.tracks[t].id).collect();
    drop(store);
    let writers = composers(&app, &ids);
    if !writers.is_empty() {
        let wl = text(&format!("Written by {}", writers.join(", ")), "sn-sl-credit");
        wl.set_wrap(true);
        wl.set_lines(2);
        wl.set_ellipsize(pango::EllipsizeMode::End);
        wl.set_margin_top((s * 0.008) as i32);
        sized(&wl, s * 0.019, 0.0, false);
        content.append(&wl);
    }
    imp.back.add_overlay(&content);
    // Its words are drawn into an image on the next frame (see `render_text`).
    let mut st = imp.st.borrow_mut();
    st.content = Some(content.upcast());
    st.text_dirty = true;
    st.hover = None;
    drop(st);
    v.queue_draw();
}

/// Who wrote these tracks, from their tags (only when tagged; at most four names).
fn composers(app: &App, ids: &[i64]) -> Vec<String> {
    let Ok(c) = app.lib.reader() else { return Vec::new() };
    let Ok(mut q) = c.prepare("SELECT composer FROM tracks WHERE id = ?1 AND composer IS NOT NULL AND composer != ''") else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if let Ok(names) = q.query_row([id], |r| r.get::<_, String>(0)) {
            for n in names.split([';', '/']).map(str::trim).filter(|n| !n.is_empty()) {
                if !out.iter().any(|o| o == n) {
                    out.push(n.to_string());
                }
            }
        }
    }
    if out.len() > 4 {
        out.truncate(4);
        out.push("others".into());
    }
    out
}

/// A track on the back was clicked: the album plays from it, and the view follows the player.
fn play_from(v: &View, id: i64) {
    let Some(app) = app_of(v) else { return };
    v.imp().st.borrow_mut().follow = true;
    let album = v.imp().st.borrow().album;
    let (ctx, tracks, at) = {
        let s = app.store();
        match album.and_then(|a| s.album_ix.get(&a)) {
            Some(&a) => {
                let tracks = s.albums[a].tracks.clone();
                let at = tracks.iter().position(|&t| s.tracks[t].id == id).unwrap_or(0);
                (format!("album:{}", s.albums[a].id), tracks, at)
            }
            None => return,
        }
    };
    app.play(&ctx, &tracks, at, false);
}

// ------------------------------------------------------------------------------- checks

/// For checks: (open, back showing, rows on the back, the row marked playing, the front's
/// texture width, the cover's own size).
pub fn state() -> Option<(bool, bool, usize, Option<i64>, i32, u32)> {
    let v = view()?;
    let imp = v.imp();
    let mut rows = 0;
    let mut now = None;
    fn walk(w: &gtk::Widget, rows: &mut usize, now: &mut Option<i64>) {
        if let Some(id) = w.widget_name().strip_prefix("sleeve-track-").and_then(|x| x.parse::<i64>().ok()) {
            *rows += 1;
            if w.has_css_class("now") {
                *now = Some(id);
            }
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            walk(&ch, rows, now);
            c = ch.next_sibling();
        }
    }
    walk(imp.back.upcast_ref(), &mut rows, &mut now);
    let st = imp.st.borrow();
    let tex = imp.front.imp().texture.borrow().as_ref().map_or(0, |t| t.width());
    Some((v.is_visible() && st.open > 0.5, st.flip > 90.0 && !st.front_up, rows, now, tex, st.front_px))
}

/// For checks: the album shown, whether the view follows the player, whether "Go to Album"
/// shows, and how strong the light is on the front and on the back.
pub struct Detail {
    pub album: Option<i64>,
    pub follow: bool,
    pub go_visible: bool,
    pub glare: (f32, f32),
    /// The size (device pixels) the sides were made for.
    pub sides_px: u32,
}

pub fn detail() -> Option<Detail> {
    let v = view()?;
    let imp = v.imp();
    let st = imp.st.borrow();
    Some(Detail {
        album: st.album,
        follow: st.follow,
        go_visible: imp.go.borrow().as_ref().is_some_and(|g| g.is_visible()),
        glare: (st.glare[0].2, st.glare[1].2),
        sides_px: st.sides_px,
    })
}

/// For checks: the layout, the card's side and centre, and a change of album under way (its
/// direction).
#[derive(Debug)]
pub struct Placed {
    pub layout: Layout,
    pub size: f32,
    pub center: (f32, f32),
    pub swap_dir: Option<f32>,
}

pub fn layout() -> Option<Placed> {
    let v = view()?;
    let st = v.imp().st.borrow();
    Some(Placed { layout: st.layout, size: st.size, center: st.center, swap_dir: st.swap.as_ref().map(|s| s.dir) })
}

/// For checks: draws the window as GTK would within `part` (only that much redrawn, as when a
/// button is hovered: a band; or just the window, things sliding past its edge) and within
/// `whole` (around it: what it should look like), and compares them where they overlap.
/// Returns the share of `part`'s pixels that differ noticeably; with `save`, writes both there.
pub fn redraw_differs(window: &gtk::Window, part: graphene::Rect, whole: graphene::Rect, save: Option<&std::path::Path>) -> Option<f32> {
    let (w, h) = (window.width() as f32, window.height() as f32);
    let snap = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(window)).snapshot(&snap, w as f64, h as f64);
    let node = snap.to_node()?;
    let renderer = window.renderer()?;
    let (full, cut) = (renderer.render_texture(&node, Some(&whole)), renderer.render_texture(&node, Some(&part)));
    let bytes = |t: &gdk::Texture| {
        let mut d = gdk::TextureDownloader::new(t);
        d.set_format(gdk::MemoryFormat::R8g8b8a8Premultiplied);
        d.download_bytes()
    };
    let ((fb, fs), (pb, ps)) = (bytes(&full), bytes(&cut));
    let (ox, oy) = ((part.x() - whole.x()) as usize, (part.y() - whole.y()) as usize);
    let (pw, ph) = (cut.width() as usize, cut.height() as usize);
    let mut off = 0usize;
    for y in 0..ph {
        for x in 0..pw {
            let a = &pb[y * ps + x * 4..y * ps + x * 4 + 4];
            let fi = (oy + y) * fs + (ox + x) * 4;
            if a.iter().zip(&fb[fi..fi + 4]).any(|(p, q)| (*p as i32 - *q as i32).abs() > 24) {
                off += 1;
            }
        }
    }
    if let Some(dir) = save {
        let _ = full.save_to_png(dir.join("redraw-whole.png"));
        let _ = cut.save_to_png(dir.join("redraw-part.png"));
    }
    Some(off as f32 / (pw * ph).max(1) as f32)
}

/// For checks: compares, within `strip` (in the view), the window as drawn with the view drawn
/// on its own, not cut at the window's edge: what slides past the edge should look the same.
/// Returns the share of the strip's pixels that differ noticeably.
pub fn edge_differs(window: &gtk::Window, strip: graphene::Rect) -> Option<f32> {
    let v = view()?;
    let renderer = window.renderer()?;
    let render = |w: &gtk::Widget, viewport: graphene::Rect| {
        let snap = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(w)).snapshot(&snap, w.width() as f64, w.height() as f64);
        snap.to_node().map(|n| renderer.render_texture(&n, Some(&viewport)))
    };
    let at = v.compute_point(window, &graphene::Point::new(strip.x(), strip.y()))?;
    let framed = render(window.upcast_ref(), graphene::Rect::new(at.x().round(), at.y().round(), strip.width(), strip.height()))?;
    // Well around the strip, so nothing is cut near it.
    const PAD: f32 = 800.0;
    let alone = render(v.upcast_ref(), graphene::Rect::new(strip.x() - PAD, strip.y() - PAD, strip.width() + 2.0 * PAD, strip.height() + 2.0 * PAD))?;
    let bytes = |t: &gdk::Texture| {
        let mut d = gdk::TextureDownloader::new(t);
        d.set_format(gdk::MemoryFormat::R8g8b8a8Premultiplied);
        d.download_bytes()
    };
    let ((ab, as_), (bb, bs)) = (bytes(&framed), bytes(&alone));
    let (w, h) = (framed.width() as usize, framed.height() as usize);
    let mut off = 0usize;
    for y in 0..h {
        for x in 0..w {
            let (i, j) = (y * as_ + x * 4, (y + PAD as usize) * bs + (x + PAD as usize) * 4);
            if ab[i..i + 4].iter().zip(&bb[j..j + 4]).any(|(p, q)| (*p as i32 - *q as i32).abs() > 24) {
                off += 1;
            }
        }
    }
    Some(off as f32 / (w * h).max(1) as f32)
}

/// For checks: the view's size.
pub fn view_size() -> Option<(f32, f32)> {
    let v = view()?;
    Some((v.width() as f32, v.height() as f32))
}

/// For checks: the card's corners as drawn (front), in the view.
pub fn card_box() -> Option<graphene::Rect> {
    let v = view()?;
    let st = v.imp().st.borrow();
    let [x0, y0, x1, y1] = st.footprint?;
    Some(graphene::Rect::new(x0, y0, x1 - x0, y1 - y0))
}

/// For checks: stops a change of album at `p` (0 → 1); false if none is under way.
pub fn hold_swap(p: f32) -> bool {
    let Some(v) = view() else { return false };
    let mut st = v.imp().st.borrow_mut();
    let Some(sw) = st.swap.as_mut() else { return false };
    if let Some(a) = &sw.anim {
        a.pause();
    }
    sw.p = p;
    drop(st);
    v.queue_allocate();
    v.queue_draw();
    true
}

/// For checks: lets a held change of album finish.
pub fn release_swap() {
    if let Some(a) = view().and_then(|v| v.imp().st.borrow().swap.as_ref().and_then(|s| s.anim.clone())) {
        a.resume();
    }
}

/// For checks: how far a change of album has got (0 → 1), if one is under way.
pub fn swap_progress() -> Option<f32> {
    view()?.imp().st.borrow().swap.as_ref().map(|s| s.p)
}

/// For checks: the caption's place in the view.
pub fn caption_bounds() -> Option<graphene::Rect> {
    let v = view()?;
    v.imp().caption.compute_bounds(&v)
}

/// For checks: a track on the back is clicked.
pub fn click_track(id: i64) {
    if let Some(v) = view() {
        play_from(&v, id);
    }
}

/// For checks: the pointer is at (x, y) in the view (`None`: it left).
pub fn point_at(at: Option<(f32, f32)>) {
    if let Some(v) = view() {
        aim_at(&v, at);
    }
}

/// For checks: nothing is moving (no tick callback, no flip under way).
pub fn is_still() -> bool {
    view().is_none_or(|v| {
        let st = v.imp().st.borrow();
        !st.ticking && st.swap.is_none() && st.flip_anim.as_ref().is_none_or(|a| a.state() != adw::AnimationState::Playing)
    })
}

/// For checks: hold the card at this tilt.
pub fn hold_tilt(x: f32, y: f32) {
    if let Some(v) = view() {
        {
            let mut st = v.imp().st.borrow_mut();
            st.tilt = (x, y);
            st.aim = (x, y);
        }
        set_glare(&v);
        v.queue_allocate();
        v.queue_draw();
    }
}

/// For checks: the view, and the row of track `id` on the back.
pub fn widgets(id: i64) -> Option<(gtk::Widget, Option<gtk::Widget>)> {
    let v = view()?;
    fn find(w: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
        if w.widget_name() == name {
            return Some(w.clone());
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            if let Some(x) = find(&ch, name) {
                return Some(x);
            }
            c = ch.next_sibling();
        }
        None
    }
    let row = find(v.imp().back.upcast_ref(), &format!("sleeve-track-{id}"));
    Some((v.upcast(), row))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_is_the_same_for_an_album_and_ink_reads_on_it() {
        let dark = RgbaImage::from_pixel(64, 64, image::Rgba([20, 30, 60, 255]));
        let light = RgbaImage::from_pixel(64, 64, image::Rgba([235, 230, 220, 255]));
        let a = paper(&dark, 7, 128);
        let b = paper(&dark, 7, 128);
        assert_eq!(a.base.as_raw(), b.base.as_raw());
        assert_eq!(a.wear.as_raw(), b.wear.as_raw());
        assert!(a.ink_light);
        assert!(!paper(&light, 7, 128).ink_light);
        // Mid grey: dark ink, and the paper lightened until it reads.
        let mid = RgbaImage::from_pixel(64, 64, image::Rgba([140, 150, 145, 255]));
        let m = paper(&mid, 7, 128);
        assert!(!m.ink_light);
        let px = m.base.get_pixel(64, 40).0;
        let p = [px[0] as f32 / 255.0, px[1] as f32 / 255.0, px[2] as f32 / 255.0];
        let c = (relative_luminance(p) + 0.05) / (relative_luminance([0.09, 0.08, 0.075]) + 0.05);
        assert!(c >= 5.0, "{c}");
        // Close to the edge colour, mottled: not flat, not far off.
        let mean: f32 = a.base.pixels().map(|p| p.0[2] as f32).sum::<f32>() / (128.0 * 128.0);
        assert!((mean - 60.0).abs() < 12.0, "{mean}");
        assert!(a.base.pixels().any(|p| p.0[2] != a.base.get_pixel(64, 64).0[2]));
        // The wear over the print: faint everywhere (grain), stronger on the ring and edges,
        // light on dark paper.
        let alpha = |x: u32, y: u32| a.wear.get_pixel(x, y).0[3];
        let mean_a: f32 = a.wear.pixels().map(|p| p.0[3] as f32).sum::<f32>() / (128.0 * 128.0);
        assert!(mean_a > 0.5 && mean_a < 25.0, "{mean_a}");
        assert!(alpha(1, 64) > alpha(64, 64) || alpha(64, 1) > alpha(64, 64));
        // Worn edges lighten dark paper (grain alone goes both ways).
        let edge = |p: &&image::Rgba<u8>, want: u8| p.0[0] == want && p.0[3] > 4;
        let rim: Vec<_> = a.wear.enumerate_pixels().filter(|(x, y, _)| *x < 2 || *y < 2).map(|(_, _, p)| p).collect();
        let (lights, darks) = (rim.iter().filter(|p| edge(p, 255)).count(), rim.iter().filter(|p| edge(p, 0)).count());
        assert!(lights > darks * 3, "{lights} {darks}");
        assert!(a.wear.pixels().all(|p| p.0[3] <= 46));
    }

    #[test]
    fn the_card_is_centred_with_its_label_beside_and_under_it_when_narrow() {
        // A 1440×900 window: centred, as tall as it can be.
        let p = plan(1440.0, 813.0, 284.0);
        assert_eq!(p.layout, Layout::Beside);
        assert_eq!(p.size, 733.0);
        assert_eq!(p.center.0, 720.0);
        // Narrower: card and label centred together, so the card stays big.
        let p = plan(1250.0, 813.0, 284.0);
        assert_eq!(p.layout, Layout::Beside);
        assert!(p.center.0 < 625.0 && p.size >= 700.0, "{} {}", p.center.0, p.size);
        assert!(p.center.0 + p.size / 2.0 + GAP + 284.0 <= 1250.0 - EDGE + 0.5);
        // Narrow: the caption goes under the card.
        assert_eq!(plan(900.0, 813.0, 284.0).layout, Layout::Below);
        // Maximized on 1920×1080: bigger still.
        assert!(plan(1920.0, 993.0, 284.0).size > 900.0);
    }

    #[test]
    fn sides_are_square_capped_and_made_for_the_card() {
        let img = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(2000, 1800, image::Rgba([200, 10, 10, 255])));
        let s = make_sides(img.clone(), 1, 0, 1.0);
        assert_eq!(s.front.dimensions(), (FRONT_MAX, FRONT_MAX));
        assert_eq!(s.native, 1800);
        assert_eq!(s.paper.dimensions(), (BACK_PX, BACK_PX));
        assert_eq!(s.wear.dimensions(), (BACK_PX, BACK_PX));
        // A 733 px card: everything at 733.
        let s = make_sides(img.clone(), 1, 733, 1.0);
        assert_eq!((s.front.width(), s.paper.width(), s.wear.width()), (733, 733, 733));
        // Larger than the paper is made: the paper stays as made, the front grows to fit.
        let s = make_sides(img.clone(), 1, 1300, 1.0);
        assert_eq!((s.front.width(), s.paper.width()), (1300, BACK_PX));
        // A small cover is never blown up.
        let s = make_sides(image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(500, 500, image::Rgba([1, 2, 3, 255]))), 1, 733, 1.0);
        assert_eq!(s.front.width(), 500);
        // Rounded corners (the very corner pixel mostly clear), a faint light edge, the middle
        // untouched.
        let s = make_sides(img.clone(), 1, 733, 1.0);
        let (f, last) = (&s.front, 732);
        assert!(f.get_pixel(0, 0).0[3] < 128 && f.get_pixel(last, last).0[3] < 128);
        assert_eq!(f.get_pixel(2, 2).0[3], 255);
        assert_eq!(f.get_pixel(0, 300).0[3], 255);
        assert!(f.get_pixel(0, 300).0[1] > 10 && f.get_pixel(0, 300).0[1] < 40, "{:?}", f.get_pixel(0, 300));
        assert_eq!(f.get_pixel(300, 300).0, [200, 10, 10, 255]);
        assert!(s.paper.get_pixel(0, 0).0[3] < 128);
        assert_eq!(s.paper.get_pixel(0, 300).0[3], 255);
        // Remade only when it would look different.
        assert!(!sides_differ(733, 740, 1800));
        assert!(sides_differ(733, 900, 1800));
        assert!(!sides_differ(1100, 1300, 1000), "a 1000 px cover and the paper look the same at both");
    }
}
