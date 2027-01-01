//! Colour extraction from artwork, in OKLab so lightness/chroma adjustments look even.
//!
//! k-means over a 32×32 thumbnail; the chosen colour favours large *and* colourful clusters.
//! From it we derive a dark background tint for heroes and a brighter accent for controls,
//! both clamped so text on top keeps good contrast.

use image::RgbImage;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Tint for hero gradients (dark, moderately saturated).
    pub tint: [u8; 3],
    /// Accent for the play button / progress (bright, saturated).
    pub accent: [u8; 3],
}

impl Palette {
    pub fn hex(c: [u8; 3]) -> String {
        format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
    }
}

pub fn extract(img: &RgbImage) -> Palette {
    let small = image::imageops::resize(img, 32, 32, image::imageops::FilterType::Triangle);
    let px: Vec<[f32; 3]> = small.pixels().map(|p| srgb_to_oklab(p.0)).collect();

    // k-means, deterministic init: k samples spread across lightness order.
    let k = 6;
    let mut by_l: Vec<usize> = (0..px.len()).collect();
    by_l.sort_by(|a, b| px[*a][0].total_cmp(&px[*b][0]));
    let mut centres: Vec<[f32; 3]> = (0..k).map(|i| px[by_l[(i * 2 + 1) * px.len() / (2 * k)]]).collect();
    let mut assign = vec![0usize; px.len()];
    for _ in 0..12 {
        for (i, p) in px.iter().enumerate() {
            assign[i] = (0..k)
                .min_by(|a, b| dist2(p, &centres[*a]).total_cmp(&dist2(p, &centres[*b])))
                .unwrap();
        }
        let mut sums = vec![[0f32; 4]; k];
        for (i, p) in px.iter().enumerate() {
            let s = &mut sums[assign[i]];
            s[0] += p[0];
            s[1] += p[1];
            s[2] += p[2];
            s[3] += 1.0;
        }
        for (c, s) in centres.iter_mut().zip(&sums) {
            if s[3] > 0.0 {
                *c = [s[0] / s[3], s[1] / s[3], s[2] / s[3]];
            }
        }
    }
    let mut counts = vec![0usize; k];
    for a in &assign {
        counts[*a] += 1;
    }

    let total = px.len() as f32;
    let best = (0..k)
        .max_by(|a, b| score(&centres[*a], counts[*a], total).total_cmp(&score(&centres[*b], counts[*b], total)))
        .unwrap();
    let [_, a, b] = centres[best];
    let chroma = (a * a + b * b).sqrt();
    let hue = b.atan2(a);

    let tint = oklch_to_srgb(0.36, chroma.min(0.11), hue);
    let accent = oklch_to_srgb(0.80, chroma.clamp(0.06, 0.15), hue);
    Palette { tint, accent }
}

/// A colour from elsewhere (picked by hand, the desktop's) as an accent: its hue, and its
/// lightness and strength as far as dark text on it, and the colour itself as text on the
/// background, stay easy to read.
pub fn accent_of(c: [u8; 3]) -> [u8; 3] {
    let [l, a, b] = srgb_to_oklab(c);
    oklch_to_srgb(l.clamp(0.74, 0.92), a.hypot(b).min(0.19), b.atan2(a))
}

/// The dark header tint that goes with a colour.
pub fn tint_of(c: [u8; 3]) -> [u8; 3] {
    let [_, a, b] = srgb_to_oklab(c);
    oklch_to_srgb(0.36, a.hypot(b).min(0.11), b.atan2(a))
}

fn score(c: &[f32; 3], count: usize, total: f32) -> f32 {
    let chroma = (c[1] * c[1] + c[2] * c[2]).sqrt();
    let l = c[0];
    // Penalise near-black and near-white clusters; reward colourfulness and size.
    let l_pen = if !(0.18..=0.92).contains(&l) { 0.25 } else { 1.0 };
    (count as f32 / total).sqrt() * (chroma + 0.015) * l_pen
}

fn dist2(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}
fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

fn srgb_to_oklab(p: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = p.map(|v| srgb_to_linear(v as f32 / 255.0));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn oklch_to_srgb(l: f32, c: f32, h: f32) -> [u8; 3] {
    // Reduce chroma until the colour fits in sRGB.
    let mut c = c;
    loop {
        let (a, b) = (c * h.cos(), c * h.sin());
        let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        let rgb = [
            4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_,
            -1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_,
            -0.0041960863 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_,
        ];
        if rgb.iter().all(|v| (-0.001..=1.001).contains(v)) || c < 0.005 {
            return rgb.map(|v| (linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8);
        }
        c *= 0.9;
    }
}
