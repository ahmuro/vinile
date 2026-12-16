//! The music library: an index of the files in the music folder, kept in sync live.
//!
//! The audio files are only ever *read*. The single kind of file this crate writes inside the
//! music folder is a playlist (`.m3u8`/`.m3u`), when an entry has to follow a renamed file.

pub mod analysis;
pub mod artwork;
pub mod backup;
pub mod db;
pub mod edit;
pub mod identity;
pub mod insights;
pub mod mixes;
pub mod model;
pub mod online;
pub mod mp4;
pub mod palette;
pub mod plays;
pub mod replace;
pub mod sync;
pub mod tags;
pub mod user;
pub mod watch;

/// An entry of a playlist file, every line of it (removals keep them for Undo).
pub use vinile_playlists::Entry as PlaylistEntry;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use crossbeam_channel::{unbounded, Receiver, Sender};
use rusqlite::Connection;

pub use sync::Report;

/// The app's folder name before it was renamed to Vinile (2026-12-12).
const OLD_NAME: &str = "sonance";

/// Where Vinile keeps its own data (never inside the music folder).
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data: PathBuf,
    pub cache: PathBuf,
    pub config: PathBuf,
}

impl AppPaths {
    pub fn standard() -> Self {
        let base = |d: Option<PathBuf>, fallback: &str| {
            d.unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(fallback)).join("vinile")
        };
        AppPaths {
            data: base(dirs::data_dir(), ".local/share"),
            cache: base(dirs::cache_dir(), ".cache"),
            config: base(dirs::config_dir(), ".config"),
        }
    }

    /// Move the folders kept under the app's old name (`~/.local/share/sonance`, … until
    /// 2026-12-12) to the new ones, each only where the new one doesn't exist yet. A rename
    /// inside the same parent folder: instant, nothing copied. Returns what moved.
    pub fn move_from_old_name(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut moved = Vec::new();
        for new in [&self.data, &self.cache, &self.config] {
            let Some(old) = new.parent().map(|p| p.join(OLD_NAME)) else { continue };
            if old.is_dir() && !new.exists() && std::fs::rename(&old, new).is_ok() {
                moved.push((old, new.clone()));
            }
        }
        moved
    }

    /// Everything under one directory (tests, portable runs).
    pub fn under(dir: &Path) -> Self {
        AppPaths { data: dir.join("data"), cache: dir.join("cache"), config: dir.join("config") }
    }

    pub fn db(&self) -> PathBuf {
        self.data.join("library.db")
    }
}

/// `XDG_MUSIC_DIR` (from `user-dirs.dirs`), the library root by default.
pub fn default_music_dir() -> Option<PathBuf> {
    dirs::audio_dir()
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Rewrite `.m3u8` entries when the file they point at is renamed/moved.
    pub auto_repair_playlists: bool,
    /// Wildcard patterns (`*`, `?`) of files to leave out. A pattern without `/` matches file
    /// names, one with `/` matches the path relative to the music folder. Ignored files are
    /// treated like missing ones: hidden, with their history kept.
    pub ignore: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options { auto_repair_playlists: true, ignore: Vec::new() }
    }
}

/// `*` matches any run of characters (including `/`), `?` one character; case-insensitive.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[derive(Debug)]
pub enum LibraryEvent {
    ScanStarted,
    /// Files read so far in a scan with many to read (the first one, say), out of `total`.
    ScanProgress { done: usize, total: usize },
    ScanFinished(Box<Report>),
    /// A live change batch was applied.
    Changed(Box<Report>),
}

pub struct Library {
    pub(crate) root: PathBuf,
    pub(crate) paths: AppPaths,
    pub(crate) art: artwork::ArtCache,
    pub(crate) writer: Mutex<Connection>,
    pub(crate) options: RwLock<Options>,
    events: Sender<LibraryEvent>,
}

impl Library {
    pub fn open(root: &Path, paths: AppPaths, options: Options) -> anyhow::Result<(Arc<Self>, Receiver<LibraryEvent>)> {
        let root = root.canonicalize()?;
        let writer = db::open_writer(&paths.db())?;
        let art = artwork::ArtCache::new(paths.cache.join("art"))?;
        let (tx, rx) = unbounded();
        Ok((Arc::new(Library { root, paths, art, writer: Mutex::new(writer), options: RwLock::new(options), events: tx }), rx))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn options(&self) -> Options {
        self.options.read().unwrap().clone()
    }

    /// Change options at runtime (a changed ignore list takes effect at the next reconcile).
    pub fn set_options(&self, o: Options) {
        *self.options.write().unwrap() = o;
    }

    /// Is this path (relative to the music folder) excluded by an ignore pattern?
    pub fn is_ignored(&self, rel: &str) -> bool {
        let o = self.options.read().unwrap();
        let name = rel.rsplit('/').next().unwrap_or(rel);
        o.ignore.iter().filter(|p| !p.trim().is_empty()).any(|p| {
            let p = p.trim();
            if p.contains('/') { wildcard_match(p, rel) } else { wildcard_match(p, name) }
        })
    }

    pub fn art(&self) -> &artwork::ArtCache {
        &self.art
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// Compare the whole folder with the database and apply the differences
    /// (`force` re-reads every file even if size/mtime are unchanged).
    pub fn reconcile(&self, force: bool) -> anyhow::Result<Report> {
        self.emit(LibraryEvent::ScanStarted);
        let t = std::time::Instant::now();
        let report = self.reconcile_all(force)?;
        tracing::debug!(
            "scan took {} ms: {} new, {} changed, {} gone",
            t.elapsed().as_millis(),
            report.added.len(),
            report.updated.len(),
            report.missing.len()
        );
        self.emit(LibraryEvent::ScanFinished(Box::new(report.clone())));
        Ok(report)
    }

    /// Apply the current state of specific paths (what the watcher does).
    pub fn apply_paths(&self, paths: &[PathBuf]) -> anyhow::Result<Report> {
        self.apply(paths, false)
    }

    /// Start watching the music folder for changes.
    pub fn watch(self: &Arc<Self>) -> anyhow::Result<watch::Watcher> {
        watch::start(self.clone())
    }

    /// A read-only connection for queries (one per thread).
    pub fn reader(&self) -> anyhow::Result<Connection> {
        db::open_reader(&self.paths.db())
    }

    pub(crate) fn emit(&self, e: LibraryEvent) {
        let _ = self.events.send(e);
    }
}

/// How many audio files a folder holds (as a scan would find them, without reading any): for
/// showing a folder before choosing it.
pub fn count_audio_files(root: &Path) -> usize {
    walkdir::WalkDir::new(root)
        .follow_links(true)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && sync::kind_of(e.path()) == Some(sync::Kind::Audio))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_under_the_old_name_move_once_and_never_over_new_ones() {
        let t = tempfile::tempdir().unwrap();
        let (share, cache, config) = (t.path().join("share"), t.path().join("cache"), t.path().join("config"));
        // Data and config exist under the old name; cache already exists under the new one.
        std::fs::create_dir_all(share.join(OLD_NAME).join("backups")).unwrap();
        std::fs::write(share.join(OLD_NAME).join("library.db"), b"db").unwrap();
        std::fs::create_dir_all(config.join(OLD_NAME)).unwrap();
        std::fs::write(config.join(OLD_NAME).join("settings.json"), b"{}").unwrap();
        std::fs::create_dir_all(cache.join(OLD_NAME)).unwrap();
        std::fs::create_dir_all(cache.join("vinile")).unwrap();
        let p = AppPaths { data: share.join("vinile"), cache: cache.join("vinile"), config: config.join("vinile") };
        let moved = p.move_from_old_name();
        assert_eq!(moved.len(), 2);
        assert_eq!(std::fs::read(p.db()).unwrap(), b"db");
        assert!(p.data.join("backups").is_dir() && p.config.join("settings.json").is_file());
        assert!(!share.join(OLD_NAME).exists() && !config.join(OLD_NAME).exists());
        // The cache was left alone: the new one was there already.
        assert!(cache.join(OLD_NAME).is_dir());
        // Nothing moves a second time.
        assert!(p.move_from_old_name().is_empty());
    }
}
