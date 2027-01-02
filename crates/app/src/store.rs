//! The library as the pages show it (`vinile_catalog`), with covers GTK can draw.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use vinile_catalog::Covers;
use vinile_library::Library;

use crate::art::Art;
use crate::palette::Palette;

pub use vinile_catalog::{AlbumOrder, Rg, khz, sort_key};

pub type Track = vinile_catalog::Track<Art>;
pub type Store = vinile_catalog::Store<Art>;

pub fn load(lib: &Library) -> anyhow::Result<Store> {
    let mut p = Pictures { lib, used: HashSet::new() };
    let s = Store::load(lib, &mut p)?;
    FILE_COVERS.with(|c| c.borrow_mut().retain(|f, _| p.used.contains(f)));
    Ok(s)
}

pub fn rgb(hex: Option<String>) -> [u8; 3] {
    let h = hex.unwrap_or_default();
    let h = h.trim_start_matches('#');
    let p = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).unwrap_or(60);
    [p(0), p(2), p(4)]
}

struct Pictures<'a> {
    lib: &'a Library,
    /// Playlist covers made from picture files.
    used: HashSet<PathBuf>,
}

impl Covers for Pictures<'_> {
    type Art = Art;
    type Id = usize;

    fn cover(&mut self, hash: &str, tint: Option<String>, accent: Option<String>) -> Art {
        Art::from_cache(Palette { tint: rgb(tint), accent: rgb(accent) }, self.lib.art(), hash)
    }

    /// The user's (app data), or a `<name>.jpg/.png` next to the playlist.
    fn of_playlist(&mut self, custom: Option<&str>, list: &Path) -> Option<Art> {
        let p = match custom {
            Some(f) => self.lib.paths().data.join("playlist-covers").join(f),
            None => ["jpg", "jpeg", "png"].iter().map(|e| list.with_extension(e)).find(|p| p.is_file())?,
        };
        file_cover(&p, &mut self.used)
    }

    fn id(art: &Art) -> usize {
        art.id()
    }
}

thread_local! {
    /// Playlist covers made from picture files, kept from one snapshot to the next: decoding
    /// and scaling them on every reload (each playlist edit makes one) held up the window.
    static FILE_COVERS: RefCell<HashMap<PathBuf, (std::time::SystemTime, u64, Art)>> = RefCell::new(HashMap::new());
}

/// The cover made from picture `p`, made again only when the file changes.
fn file_cover(p: &std::path::Path, used: &mut HashSet<PathBuf>) -> Option<Art> {
    let m = std::fs::metadata(p).ok()?;
    let stamp = (m.modified().ok()?, m.len());
    used.insert(p.to_path_buf());
    if let Some(a) = FILE_COVERS.with(|c| c.borrow().get(p).filter(|e| (e.0, e.1) == stamp).map(|e| e.2.clone())) {
        return Some(a);
    }
    let a = Art::from_image_file(p)?;
    FILE_COVERS.with(|c| c.borrow_mut().insert(p.to_path_buf(), (stamp.0, stamp.1, a.clone())));
    Some(a)
}
