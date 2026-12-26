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

    /// Every variant is there, and whole (one cut short by a full disk is made again).
    pub fn is_complete(&self, hash: &str) -> bool {
        SIZES.iter().all(|s| is_whole(&self.path(hash, &s.to_string()))) && is_whole(&self.path(hash, "blur"))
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

/// The JPEG ends as one does (a file cut short doesn't).
fn is_whole(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let mut end = [0u8; 2];
    std::fs::File::open(path).and_then(|mut f| f.seek(SeekFrom::End(-2)).and_then(|_| f.read_exact(&mut end))).is_ok() && end == [0xff, 0xd9]
}

/// Written beside, then renamed into place: `path` is only ever a whole picture. (Not synced
/// to disk: a first scan writes thousands, and [`ArtCache::is_complete`] finds a broken one.)
fn write_jpeg(path: &Path, img: &DynamicImage, quality: u8) -> anyhow::Result<()> {
    use std::io::Write;
    let rgb = img.to_rgb8();
    let (tmp, f) = vinile_playlists::temp_file(path.parent().unwrap_or(Path::new(".")))?;
    let write = || -> anyhow::Result<()> {
        let mut f = std::io::BufWriter::new(f);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, quality).write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )?;
        // Dropping the writer would flush it too, but not say if that failed.
        f.flush()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    };
    write().inspect_err(|_| drop(std::fs::remove_file(&tmp)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_cut_short_is_not_complete_and_is_made_again() {
        let t = tempfile::tempdir().unwrap();
        let art = ArtCache::new(t.path().join("art")).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(700, 700, |x, y| image::Rgb([x as u8, y as u8, 90])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = png.into_inner();
        assert!(!art.is_complete("h"));
        art.render("h", &png).unwrap();
        assert!(art.is_complete("h"));
        assert_eq!(std::fs::read_dir(t.path().join("art")).unwrap().count(), SIZES.len() + 1, "no temp file is left");
        for (variant, keep) in [("640", 5000), ("blur", 1), ("104", 0)] {
            let p = art.path("h", variant);
            let whole = std::fs::read(&p).unwrap();
            std::fs::write(&p, &whole[..keep]).unwrap();
            assert!(!art.is_complete("h"), "{variant} cut to {keep} bytes");
            art.render("h", &png).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), whole);
        }
        assert!(art.is_complete("h"));
    }
}
