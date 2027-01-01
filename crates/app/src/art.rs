//! Cover art and artwork colours.
//!
//! Textures are created on first use, from the library's artwork cache files (decoding every
//! cover of a large library up front would take seconds and gigabytes). Tracks sharing a cover
//! share one `Art`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use image::{DynamicImage, RgbImage, RgbaImage, imageops};

use crate::palette::{self, Palette};
use crate::theme::Theme;

/// Save a picture as a JPEG: `file` is the whole picture or, if that fails, what it was before.
pub fn save_jpeg(img: &RgbImage, file: &Path) -> anyhow::Result<()> {
    let mut jpeg = std::io::Cursor::new(Vec::new());
    img.write_to(&mut jpeg, image::ImageFormat::Jpeg)?;
    Ok(vinile_playlists::write_atomic(file, jpeg.get_ref())?)
}

#[derive(Clone)]
pub struct Art(Rc<ArtInner>);

pub struct ArtInner {
    pub palette: Palette,
    /// thumb (104), medium (300), large (640), blurred: files in the artwork cache…
    files: Option<[PathBuf; 4]>,
    /// …or textures made in memory (custom playlist covers).
    fixed: Option<[gdk::Texture; 4]>,
}

impl std::ops::Deref for Art {
    type Target = ArtInner;
    fn deref(&self) -> &ArtInner {
        &self.0
    }
}

/// Recently used cover textures. Scrolling through 1,800 albums must not keep 1,800 decoded
/// covers alive: the least recently used ones are dropped (widgets showing them keep their own
/// reference).
struct TextureCache {
    map: HashMap<(usize, usize), (gdk::Texture, u64)>,
    tick: u64,
}

const CACHE_LIMITS: [usize; 4] = [900, 160, 24, 24];

thread_local! {
    static CACHE: RefCell<TextureCache> = RefCell::new(TextureCache { map: HashMap::new(), tick: 0 });
}

impl Art {
    /// From the library's artwork cache (`<hash>-104.jpg`, `-300`, `-640`, `-blur`).
    pub fn from_cache(palette: Palette, cache: &vinile_library::artwork::ArtCache, hash: &str) -> Art {
        Art(Rc::new(ArtInner {
            palette,
            files: Some([cache.path(hash, "104"), cache.path(hash, "300"), cache.path(hash, "640"), cache.path(hash, "blur")]),
            fixed: None,
        }))
    }

    /// From any image file (custom playlist covers), rendered once into all sizes.
    pub fn from_image_file(path: &Path) -> Option<Art> {
        let img = vinile_library::artwork::open(path).ok()?;
        let (w, h) = (img.width(), img.height());
        let side = w.min(h);
        let img: DynamicImage = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
        let rgb: RgbImage = img.to_rgb8();
        let palette = palette::extract(&rgb);
        let rgba = img.to_rgba8();
        let sized = |n: u32| texture(&imageops::resize(&rgba, n, n, imageops::FilterType::Lanczos3));
        let tiny = imageops::blur(&imageops::resize(&rgba, 40, 40, imageops::FilterType::Triangle), 3.0);
        let blurred = texture(&imageops::resize(&tiny, 400, 400, imageops::FilterType::CatmullRom));
        Some(Art(Rc::new(ArtInner { palette, files: None, fixed: Some([sized(104), sized(300), sized(640), blurred]) })))
    }

    fn get(&self, i: usize) -> gdk::Texture {
        if let Some(f) = &self.fixed {
            return f[i].clone();
        }
        let key = (self.id(), i);
        CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.tick += 1;
            let tick = c.tick;
            if let Some(e) = c.map.get_mut(&key) {
                e.1 = tick;
                return e.0.clone();
            }
            let t = self
                .files
                .as_ref()
                .and_then(|f| gdk::Texture::from_filename(&f[i]).ok())
                .unwrap_or_else(placeholder);
            c.map.insert(key, (t.clone(), tick));
            let n = c.map.keys().filter(|k| k.1 == i).count();
            if n > CACHE_LIMITS[i]
                && let Some(old) = c.map.iter().filter(|(k, _)| k.1 == i).min_by_key(|(_, v)| v.1).map(|(k, _)| *k) {
                    c.map.remove(&old);
                }
            t
        })
    }

    pub fn thumb(&self) -> gdk::Texture {
        self.get(0)
    }
    pub fn medium(&self) -> gdk::Texture {
        self.get(1)
    }
    pub fn large(&self) -> gdk::Texture {
        self.get(2)
    }
    pub fn blurred(&self) -> gdk::Texture {
        self.get(3)
    }
    /// The large cover as a file (for MPRIS).
    pub fn large_path(&self) -> Option<&Path> {
        self.files.as_ref().map(|f| f[2].as_path())
    }
    /// Identity (tracks sharing a cover share it).
    pub fn id(&self) -> usize {
        Rc::as_ptr(&self.0) as usize
    }
    /// The best size for a widget of `px` logical pixels at this scale.
    pub fn for_size(&self, px: i32, scale: i32) -> gdk::Texture {
        let need = px * scale.max(1);
        if need <= 104 {
            self.thumb()
        } else if need <= 300 {
            self.medium()
        } else {
            self.large()
        }
    }
}

fn placeholder() -> gdk::Texture {
    texture(&RgbaImage::from_pixel(4, 4, image::Rgba([40, 40, 44, 255])))
}

pub fn texture(img: &RgbaImage) -> gdk::Texture {
    let bytes = glib::Bytes::from(img.as_raw().as_slice());
    gdk::MemoryTexture::new(img.width() as i32, img.height() as i32, gdk::MemoryFormat::R8g8b8a8, &bytes, img.width() as usize * 4)
        .upcast()
}

/// Per-palette CSS classes, so each hero and tile takes its own artwork's colours while the
/// player bar follows the playing track, and the theme around them (see [`crate::theme`]).
///
/// New classes are written into the stylesheet once per main-loop turn, not one by one: every
/// reload restyles the whole window, and a page of artist tiles asks for hundreds of classes.
#[derive(Default)]
pub struct Palettes {
    ids: RefCell<HashMap<[[u8; 3]; 2], usize>>,
    /// Every palette asked for, by its number.
    known: RefCell<Vec<Palette>>,
    theme: std::cell::Cell<Theme>,
    css: Rc<RefCell<String>>,
    pending: Rc<std::cell::Cell<bool>>,
    pub provider: gtk::CssProvider,
}

impl Palettes {
    /// The class for what shows the picture itself (a tile, a mix's cover, the lyrics).
    pub fn class_for(&self, p: &Palette) -> String {
        format!("pal-{}", self.id(p))
    }

    /// The class for a page header or the player bar: the picture's colours, unless the theme
    /// has others for them.
    pub fn header_class(&self, p: &Palette) -> String {
        format!("hpal-{}", self.id(p))
    }

    pub fn theme(&self) -> Theme {
        self.theme.get()
    }

    /// Another theme: everything on screen changes to it at once.
    pub fn set_theme(&self, t: Theme) {
        if self.theme.replace(t) == t && !self.css.borrow().is_empty() {
            return;
        }
        let mut css = t.root_css();
        for (id, p) in self.known.borrow().iter().enumerate() {
            css.push_str(&t.palette_css(id, p));
        }
        *self.css.borrow_mut() = css;
        self.load_soon();
    }

    fn id(&self, p: &Palette) -> usize {
        let mut known = self.known.borrow_mut();
        let n = known.len();
        let id = *self.ids.borrow_mut().entry([p.tint, p.accent]).or_insert(n);
        if id == n {
            known.push(*p);
            self.css.borrow_mut().push_str(&self.theme.get().palette_css(id, p));
            self.load_soon();
        }
        id
    }

    fn load_soon(&self) {
        if self.pending.replace(true) {
            return;
        }
        let (css, pending, provider) = (self.css.clone(), self.pending.clone(), self.provider.clone());
        // Before the next frame is laid out, so new widgets get their colours at once.
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            pending.set(false);
            provider.load_from_string(&css.borrow());
            glib::ControlFlow::Break
        });
    }
}
