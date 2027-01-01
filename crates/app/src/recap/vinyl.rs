//! A record's surface under a light, worked out point by point. The grooves run round the
//! centre, so a light shows as a streak across them (an anisotropic highlight), split at its
//! edges into neighbouring colours as fine grooves do. Used for the cards' background (a close
//! look at one big record) and for the small records on them.
//!
//! Only arithmetic on pixels: it runs on any thread, and is spread over several.

use image::RgbaImage;

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt().max(1e-6);
    a.map(|v| v / l)
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// An sRGB colour as linear light.
pub fn linear(c: [u8; 3]) -> V3 {
    c.map(|v| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    })
}

fn srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// How bright linear light looks (WCAG relative luminance).
pub fn luminance(c: V3) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

// ------------------------------------------------------------------------------- noise

fn hash(mut x: u32) -> f32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x as f32 / u32::MAX as f32
}

/// Smooth noise along a line (0..1).
fn noise(x: f32, seed: u32) -> f32 {
    let i = x.floor();
    let f = smooth(x - i);
    let h = |k: f32| hash((k as i32 as u32).wrapping_add(seed.wrapping_mul(7919)));
    h(i) * (1.0 - f) + h(i + 1.0) * f
}

/// The size of the film grain's clumps (pixels), and how strongly it shows.
const GRAIN: f32 = 2.3;
const GRAIN_DEPTH: f32 = 0.066;
/// The small records have less of it, so that their grooves still show.
const DISC_GRAIN_DEPTH: f32 = GRAIN_DEPTH * 0.65;

/// Film grain at a point (about -1..1), from two lattices turned against each other so that no
/// grid shows.
fn film(x: f32, y: f32, seed: u32) -> f32 {
    let clump = |x: f32, y: f32, seed: u32| {
        let (ix, iy) = (x.floor(), y.floor());
        let (fx, fy) = (smooth(x - ix), smooth(y - iy));
        let h = |a: f32, b: f32| hash((a as i32 as u32).wrapping_mul(73_856_093) ^ (b as i32 as u32).wrapping_mul(19_349_663) ^ seed) - 0.5;
        (h(ix, iy) * (1.0 - fx) + h(ix + 1.0, iy) * fx) * (1.0 - fy) + (h(ix, iy + 1.0) * (1.0 - fx) + h(ix + 1.0, iy + 1.0) * fx) * fy
    };
    let a = clump((x * 0.85 + y * 0.53) / GRAIN, (y * 0.85 - x * 0.53) / GRAIN, seed);
    let b = clump((x * 0.36 - y * 0.93) / (GRAIN * 0.7), (y * 0.36 + x * 0.93) / (GRAIN * 0.7), seed ^ 0x5bd1);
    a * 1.56 + b * 1.08
}

/// Light to a pixel, as film would: highlights roll off instead of clipping, and the grain is
/// strongest in the mid-tones.
fn develop(c: V3, grain: f32) -> [f32; 3] {
    c.map(|v| {
        let v = srgb(1.0 - (-v * 1.25).exp());
        ((v + grain * (0.35 + v * (1.0 - v) * 2.0)) * 255.0).clamp(0.0, 255.0)
    })
}

// ------------------------------------------------------------------------------- lights

/// A light: where it is (in record radii from the centre, and above it), its colour and
/// strength, and how narrow its streak is.
#[derive(Clone, Copy)]
struct Light {
    at: V3,
    colour: V3,
    power: f32,
    tight: f32,
}

/// One lamp over a record, in the accent's colours.
#[derive(Clone, Copy)]
pub struct Lamp {
    /// Where it shines from, seen from the record's centre (degrees, clockwise from the right).
    pub angle: f32,
    /// How far out and how high, in record radii.
    pub dist: f32,
    pub height: f32,
    pub power: f32,
    pub tight: f32,
    /// How far apart its colours fan out (degrees).
    pub fan: f32,
    /// How much of the accent's colour it keeps (0: grey light).
    pub colour: f32,
}

impl Lamp {
    /// White light with the accent around it, and the accent's neighbours at its edges.
    fn lights(self, accent: [u8; 3]) -> impl Iterator<Item = Light> {
        let parts: [(f32, [u8; 3], f32, f32); 6] = [
            (-2.4, turn(accent, -20.0), 0.34, 1.0),
            (-1.1, turn(accent, -8.0), 0.55, 1.2),
            (0.0, accent, 0.26, 0.35),
            (0.0, [255, 250, 244], 0.60, 3.4),
            (1.1, turn(accent, 8.0), 0.55, 1.2),
            (2.4, turn(accent, 20.0), 0.34, 1.0),
        ];
        parts.into_iter().map(move |(off, c, power, tight)| {
            let a = (self.angle + off * self.fan).to_radians();
            let c = linear(c);
            let grey = luminance(c);
            Light {
                at: [a.cos() * self.dist, a.sin() * self.dist, self.height],
                colour: c.map(|v| grey + (v - grey) * self.colour),
                power: self.power * power,
                tight: self.tight * tight,
            }
        })
    }
}

/// The same colour turned round the colour wheel (degrees). A grey stays grey.
fn turn(c: [u8; 3], deg: f32) -> [u8; 3] {
    let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    if d < 1e-4 {
        return c;
    }
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    let h = (h + deg / 60.0).rem_euclid(6.0);
    // A light's edges are purer than its middle (not by much when it is nearly grey).
    let s = d / max;
    let chroma = max * s.max((s * 4.0).min(0.55));
    let x = chroma * (1.0 - ((h % 2.0) - 1.0).abs());
    let rgb = match h as i32 {
        0 => [chroma, x, 0.0],
        1 => [x, chroma, 0.0],
        2 => [0.0, chroma, x],
        3 => [0.0, x, chroma],
        4 => [x, 0.0, chroma],
        _ => [chroma, 0.0, x],
    };
    rgb.map(|v| ((v + max - chroma) * 255.0).round() as u8)
}

// ------------------------------------------------------------------------------- the record

/// A record lying on the picture: its centre and radius (pixels), and how much of it the label
/// takes (0: no label, as in a close look at its grooves).
#[derive(Clone, Copy)]
pub struct Record {
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub label: f32,
    /// Another seed, another record.
    pub seed: u32,
}

impl Record {
    /// The light coming off the vinyl at a point (linear).
    fn shade(&self, lights: &[Light], x: f32, y: f32) -> V3 {
        let (px, py) = ((x - self.cx) / self.r, (y - self.cy) / self.r);
        let d = (px * px + py * py).sqrt().max(1e-4);
        // Along the groove.
        let t = [-py / d, px / d, 0.0];
        let radius = d * self.r;
        let s = self.seed;
        // Grooves of a few widths, and smooth rings between the tracks.
        let fine = noise(radius * 0.55, s) * 0.5 + noise(radius * 0.21, s + 1) * 0.3 + noise(radius * 0.05, s + 2) * 0.2;
        let mut groove = 0.35 + 1.25 * fine;
        let track = (self.r * 0.118).max(20.0);
        let k = (radius / track).floor();
        let near = (radius - track * (k + 0.25 + 0.5 * hash(k as u32 + s * 31))).abs();
        let w = (self.r * 0.0035).clamp(1.2, 4.0);
        if near < w * 2.0 {
            groove *= 0.25 + 0.75 * ((near - w).max(0.0) / w);
        }
        // Round the label and at the rim there are none.
        let dead = d < self.label * 1.14 || d > 0.985;
        if dead {
            groove = 0.55;
        }
        let view = unit([-px * 0.35, -py * 0.35, 2.2]);
        let mut out = [0.0055, 0.0055, 0.0068].map(|v| v * (0.7 + 0.6 * fine));
        for l in lights {
            let to = sub(l.at, [px, py, 0.0]);
            let u = unit(to);
            let th = dot(t, unit([u[0] + view[0], u[1] + view[1], u[2] + view[2]]));
            let n = l.tight * if dead { 0.5 } else { 0.8 + 0.5 * fine };
            let spec = (1.0 - th * th).max(0.0).powf(n) * l.power * groove / (0.35 + dot(to, to));
            for (o, c) in out.iter_mut().zip(l.colour) {
                *o += c * spec;
            }
        }
        out
    }
}

/// Where text lies on the card: the surface keeps its light low there, whatever the text's
/// length and the accent.
pub struct Quiet {
    w: usize,
    grid: Vec<f32>,
}

/// The mask is worked out every so many pixels.
const STEP: f32 = 8.0;
/// How bright the surface may get behind text (linear light).
const CEILING: f32 = 0.026;

impl Quiet {
    /// `texts`: x, y, width, height.
    pub fn new(w: u32, h: u32, texts: &[[f32; 4]]) -> Quiet {
        let (gw, gh) = ((w as f32 / STEP) as usize + 2, (h as f32 / STEP) as usize + 2);
        let mut grid = Vec::with_capacity(gw * gh);
        for gy in 0..gh {
            for gx in 0..gw {
                let (x, y) = (gx as f32 * STEP, gy as f32 * STEP);
                // Full a little way round each text, then fading out slowly (a quick fade shows
                // as a dark box); neighbours add up.
                let open: f32 = texts
                    .iter()
                    .map(|[tx, ty, tw, th]| {
                        let dx = (tx - x).max(x - tx - tw).max(0.0);
                        let dy = (ty - y).max(y - ty - th).max(0.0);
                        smooth(((dx * dx + dy * dy).sqrt() - 10.0) / 300.0)
                    })
                    .product();
                grid.push(1.0 - open);
            }
        }
        Quiet { w: gw, grid }
    }

    fn at(&self, x: f32, y: f32) -> f32 {
        let (gx, gy) = (x / STEP, y / STEP);
        let (ix, iy, fx, fy) = (gx as usize, gy as usize, gx.fract(), gy.fract());
        let g = |a: usize, b: usize| self.grid[b * self.w + a];
        (g(ix, iy) * (1.0 - fx) + g(ix + 1, iy) * fx) * (1.0 - fy) + (g(ix, iy + 1) * (1.0 - fx) + g(ix + 1, iy + 1) * fx) * fy
    }
}

/// Make a picture from its pixels' centres, a band of rows per thread.
fn paint(w: u32, h: u32, pixel: impl Fn(f32, f32) -> [u8; 4] + Sync) -> RgbaImage {
    let mut img = RgbaImage::new(w, h);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8);
    let rows = (h as usize).div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (band, pixels) in img.chunks_mut(rows * w as usize * 4).enumerate() {
            let pixel = &pixel;
            s.spawn(move || {
                for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let (x, y) = (i % w as usize, band * rows + i / w as usize);
                    *p = pixel(x as f32 + 0.5, y as f32 + 0.5);
                }
            });
        }
    });
    img
}

/// A whole card covered by one big record's surface.
pub fn backdrop(w: u32, h: u32, rec: Record, lamps: &[Lamp], accent: [u8; 3], quiet: &Quiet) -> RgbaImage {
    let lights: Vec<Light> = lamps.iter().flat_map(|l| l.lights(accent)).collect();
    paint(w, h, |x, y| {
        let c = rec.shade(&lights, x, y);
        // Near text the light is pressed under a ceiling: the grooves stay, the glare goes.
        let pressed = 1.0 / (1.0 + luminance(c) / CEILING);
        let q = quiet.at(x, y);
        let [r, g, b] = develop(c.map(|v| v * (1.0 - q + q * pressed)), film(x, y, rec.seed) * GRAIN_DEPTH).map(|v| v.round() as u8);
        [r, g, b, 255]
    })
}

/// One record seen from above, `px` across, with a picture (square) as its label, or a plain
/// label in the accent.
pub fn disc(px: u32, label_share: f32, picture: Option<&RgbaImage>, lamps: &[Lamp], accent: [u8; 3], seed: u32) -> RgbaImage {
    let r = px as f32 / 2.0;
    let rec = Record { cx: r, cy: r, r, label: label_share, seed };
    let lights: Vec<Light> = lamps.iter().flat_map(|l| l.lights(accent)).collect();
    let label_r = r * label_share;
    let label_px = (label_r * 2.0).ceil() as u32 + 2;
    let picture = picture.map(|p| image::imageops::resize(p, label_px, label_px, image::imageops::FilterType::Lanczos3));
    let hole = (r * 0.018).max(3.0);
    // A thin ring of light at a distance from the centre.
    let ring = |d: f32, at: f32, w: f32| (1.0 - ((d - at) / w).abs()).max(0.0);
    let lighten = |c: &mut [f32; 3], k: f32| c.iter_mut().for_each(|v| *v += (255.0 - *v) * k);
    paint(px, px, |x, y| {
        let d = ((x - r).powi(2) + (y - r).powi(2)).sqrt();
        let alpha = (r - d).clamp(0.0, 1.0);
        if alpha <= 0.0 {
            return [0; 4];
        }
        let mut c = develop(rec.shade(&lights, x, y), film(x, y, seed) * DISC_GRAIN_DEPTH);
        // The rim catches light from above.
        lighten(&mut c, ring(d, r - 1.6, 1.4) * (0.10 + 0.22 * ((r - y) / r).max(0.0)));
        let on = (label_r - d + 0.5).clamp(0.0, 1.0);
        if on > 0.0 {
            let (lx, ly) = (x - r + label_r, y - r + label_r);
            let mut p = match &picture {
                Some(i) => {
                    let q = i.get_pixel((lx.max(0.0) as u32).min(label_px - 1), (ly.max(0.0) as u32).min(label_px - 1)).0;
                    [q[0], q[1], q[2]].map(f32::from)
                }
                None => accent.map(|v| (f32::from(v) * (1.06 - 0.22 * ly / (2.0 * label_r))).min(255.0)),
            };
            // A pressed edge round the label.
            lighten(&mut p, ring(d, label_r - 1.5, 1.5) * 0.28);
            for (v, p) in c.iter_mut().zip(p) {
                *v = *v * (1.0 - on) + p * on;
            }
        }
        lighten(&mut c, ring(d, hole + 1.5, 1.5) * 0.5);
        let in_hole = (hole - d + 0.5).clamp(0.0, 1.0);
        let [r8, g8, b8] = c.map(|v| (v * (1.0 - in_hole) + 9.0 * in_hole).round() as u8);
        [r8, g8, b8, (alpha * 255.0).round() as u8]
    })
}

/// What stands in for a cover there is none of: a plain sleeve in the accent's dark tone, worn
/// where the record sits.
pub fn plain_sleeve(px: u32, accent: [u8; 3]) -> RgbaImage {
    let base = linear(accent).map(|v| v * 0.10 + 0.004);
    let r = px as f32 / 2.0;
    paint(px, px, |x, y| {
        let d = ((x - r).powi(2) + (y - r).powi(2)).sqrt() / r;
        let worn = (1.0 - ((d - 0.90) / 0.035).abs()).max(0.0) * 0.5;
        let fall = 1.25 - 0.5 * (x + y) / (2.0 * px as f32);
        let [r8, g8, b8] = develop(base.map(|v| v * fall * (1.0 + worn)), film(x, y, 3) * DISC_GRAIN_DEPTH).map(|v| v.round() as u8);
        [r8, g8, b8, 255]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAMP: Lamp = Lamp { angle: 150.0, dist: 0.85, height: 0.6, power: 1.15, tight: 95.0, fan: 5.5, colour: 1.0 };

    /// WCAG contrast of `ink` (with its alpha) over the brightest 5 % of a part of the picture.
    fn contrast(img: &RgbaImage, [x, y, w, h]: [u32; 4], ink: [u8; 3], alpha: f32) -> f32 {
        let mut under: Vec<[u8; 3]> = (y..y + h).flat_map(|y| (x..x + w).map(move |x| (x, y))).map(|(x, y)| img.get_pixel(x, y).0).map(|p| [p[0], p[1], p[2]]).collect();
        under.sort_by(|a, b| luminance(linear(*a)).total_cmp(&luminance(linear(*b))));
        let b = under[under.len() * 95 / 100];
        let mixed: Vec<u8> = ink.iter().zip(b).map(|(&i, b)| (f32::from(i) * alpha + f32::from(b) * (1.0 - alpha)).round() as u8).collect();
        (luminance(linear([mixed[0], mixed[1], mixed[2]])) + 0.05) / (luminance(linear(b)) + 0.05)
    }

    #[test]
    fn text_reads_on_the_surface_in_any_accent() {
        // Right where the light is brightest, in every accent there is to choose.
        let rec = Record { cx: 380.0, cy: 60.0, r: 500.0, label: 0.0, seed: 5 };
        let text = [[60.0, 200.0, 260.0, 40.0]];
        let (open, quiet) = (Quiet::new(400, 400, &[]), Quiet::new(400, 400, &text));
        for (name, accent) in crate::theme::PRESETS {
            let bare = backdrop(400, 400, rec, &[LAMP], accent, &open);
            let card = backdrop(400, 400, rec, &[LAMP], accent, &quiet);
            let at = [60, 200, 260, 40];
            assert!(contrast(&bare, at, [255; 3], 1.0) < 4.5, "{name}: the test's text lies in the light");
            assert!(contrast(&card, at, accent, 1.0) >= 4.5, "{name}: accent {}", contrast(&card, at, accent, 1.0));
            assert!(contrast(&card, at, [0xf6, 0xf5, 0xf3], 0.62) >= 4.5, "{name}: soft {}", contrast(&card, at, [0xf6, 0xf5, 0xf3], 0.62));
        }
    }

    #[test]
    fn a_disc_is_round_black_and_wears_its_label() {
        let red = RgbaImage::from_pixel(32, 32, image::Rgba([200, 20, 20, 255]));
        let d = disc(200, 0.5, Some(&red), &[Lamp { colour: 0.28, power: 0.7, ..LAMP }], [0x9f, 0xb4, 0xff], 1);
        assert_eq!(d.get_pixel(2, 2).0[3], 0, "nothing at the corner");
        assert_eq!(d.get_pixel(100, 2).0[3], 255);
        let label = d.get_pixel(100, 70).0;
        assert!(label[0] > 150 && label[1] < 60, "{label:?}");
        // The vinyl itself stays nearly black, and nearly grey.
        let away = |x: u32, y: u32| ((x as f32 - 100.0).powi(2) + (y as f32 - 100.0).powi(2)).sqrt();
        let vinyl: Vec<[u8; 4]> = d.enumerate_pixels().filter(|(x, y, _)| (60.0..95.0).contains(&away(*x, *y))).map(|(_, _, p)| p.0).collect();
        let mean = vinyl.iter().map(|p| f32::from(p[1])).sum::<f32>() / vinyl.len() as f32;
        assert!(mean < 90.0, "{mean}");
    }

    #[test]
    fn a_grey_accent_stays_grey() {
        assert_eq!(turn([0xc6; 3], 20.0), [0xc6; 3]);
        let silver = turn([0xc6, 0xc6, 0xcf], 20.0);
        assert!(silver.iter().max().unwrap() - silver.iter().min().unwrap() < 50, "{silver:?}");
        let c = turn([0xf0, 0x60, 0x60], 120.0);
        assert!(c[1] > c[0] && c[1] > c[2], "red turned by a third is green: {c:?}");
    }
}
