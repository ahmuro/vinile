//! Artwork cache. Each distinct embedded cover (identified by a hash of its bytes, so the 12
//! identical covers of an album are processed once) is decoded once and rendered to:
//!
//! * `<hash>-104.jpg`, `<hash>-300.jpg`, `<hash>-640.jpg`: centre-cropped squares
//!   (rows/sidebar at 2×, grids, heroes/panels)
//! * `<hash>-blur.jpg`: a soft, blurred backdrop for heroes and the lyrics panel
//!
//! plus a palette (tint/accent) stored in the database. Everything lives under
//! `~/.cache/vinile/art` and can be deleted at any time.

use std::path::{Path, PathBuf};

use image::{imageops, DynamicImage, ImageEncoder};
use xxhash_rust::xxh3::xxh3_64;

use crate::palette::{self, Palette};

pub const SIZES: [u32; 3] = [104, 300, 640];

/// Largest picture side decoded (covers are rarely over 5,000 px; a damaged or hostile file
/// claiming more is refused rather than filling the memory). `image` also caps each decode's
/// memory (512 MiB).
const MAX_SIDE: u32 = 16_384;

fn limits() -> image::Limits {
    let mut l = image::Limits::default();
    l.max_image_width = Some(MAX_SIDE);
    l.max_image_height = Some(MAX_SIDE);
    l
}

/// Decode a picture (embedded cover, fetched image) within [`MAX_SIDE`].
pub fn decode(bytes: &[u8]) -> image::ImageResult<DynamicImage> {
    let mut r = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    r.limits(limits());
    r.decode()
}

/// Decode a picture file within [`MAX_SIDE`].
pub fn open(path: &Path) -> image::ImageResult<DynamicImage> {
    let mut r = image::ImageReader::open(path)?.with_guessed_format()?;
    r.limits(limits());
    r.decode()
}

#[derive(Debug, Clone)]
pub struct ArtInfo {
    pub hash: String,
    pub width: u32,
    pub height: u32,
    pub palette: Palette,
}

#[derive(Debug, Clone)]
pub struct ArtCache {
    dir: PathBuf,
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    format!("{:016x}", xxh3_64(bytes))
}

impl ArtCache {
    pub fn new(dir: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(ArtCache { dir })
    }

    pub fn path(&self, hash: &str, variant: &str) -> PathBuf {
        self.dir.join(format!("{hash}-{variant}.jpg"))
    }

    pub fn is_complete(&self, hash: &str) -> bool {
        SIZES.iter().all(|s| self.path(hash, &s.to_string()).exists()) && self.path(hash, "blur").exists()
    }

    /// Decode, render all variants and compute the palette.
    pub fn render(&self, hash: &str, bytes: &[u8]) -> anyhow::Result<ArtInfo> {
        let img = decode(bytes)?;
        let (width, height) = (img.width(), img.height());
        let side = width.min(height);
        let square = img.crop_imm((width - side) / 2, (height - side) / 2, side, side);
        let pal = palette::extract(&square.to_rgb8());

        for size in SIZES {
            let target = size.min(side);
            let resized = square.resize_exact(target, target, imageops::FilterType::Lanczos3);
            write_jpeg(&self.path(hash, &size.to_string()), &resized, 88)?;
        }
        // Soft backdrop: tiny → gaussian → upscale (smooth and cheap).
        let tiny = square.resize_exact(40, 40, imageops::FilterType::Triangle);
        let blurred = DynamicImage::ImageRgba8(imageops::blur(&tiny.to_rgba8(), 3.0))
            .resize_exact(400, 400, imageops::FilterType::CatmullRom);
        write_jpeg(&self.path(hash, "blur"), &blurred, 85)?;
        Ok(ArtInfo { hash: hash.to_string(), width, height, palette: pal })
    }
}

fn write_jpeg(path: &Path, img: &DynamicImage, quality: u8) -> anyhow::Result<()> {
    let rgb = img.to_rgb8();
    let tmp = path.with_extension("jpg.part");
    {
        let f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        image::codecs::jpeg::JpegEncoder::new_with_quality(f, quality).write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}
