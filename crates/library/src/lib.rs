//! The music library: an index of the files in the music folder, kept in sync live.
//!
//! The audio files are only ever *read*. The single kind of file this crate writes inside the
//! music folder is a playlist (`.m3u8`/`.m3u`), when an entry has to follow a renamed file.

pub mod analysis;
pub mod artwork;
pub mod backup;
pub mod changes;
pub mod db;
pub mod edit;
mod id3;
pub mod identity;
pub mod insights;
pub mod listening;
pub mod matching;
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
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use crossbeam_channel::{unbounded, Receiver, Sender};
use rusqlite::{Connection, Transaction};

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
    /// The scan could not be done (why). What is in the library stays as it was.
    ScanFailed(String),
    /// A live change batch was applied.
    Changed(Box<Report>),
}

pub struct Library {
    pub(crate) root: PathBuf,
    pub(crate) paths: AppPaths,
    pub(crate) art: artwork::ArtCache,
    writer: Mutex<Connection>,
    /// Held while a playlist file is read, changed and written back, so an edit here and a
    /// repair after a rename (on another thread) can't undo one another. Taken before the
    /// writer, never after it.
    playlist_files: Mutex<()>,
    pub(crate) options: RwLock<Options>,
    events: Sender<LibraryEvent>,
}

impl Library {
    pub fn open(root: &Path, paths: AppPaths, options: Options) -> anyhow::Result<(Arc<Self>, Receiver<LibraryEvent>)> {
        let root = root.canonicalize()?;
        let writer = db::open_writer(&paths.db())?;
        let art = artwork::ArtCache::new(paths.cache.join("art"))?;
        let (tx, rx) = unbounded();
        Ok((Arc::new(Library { root, paths, art, writer: Mutex::new(writer), playlist_files: Mutex::new(()), options: RwLock::new(options), events: tx }), rx))
    }

    /// The one connection that writes. A panic while it was held rolled its transaction back,
    /// so it is as good as before: the lock is taken anyway, or everything that saves
    /// something (a play, a like) would fail from then on.
    pub(crate) fn writer(&self) -> MutexGuard<'_, Connection> {
        self.writer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Change the database in one go, all of it or nothing (sync with a phone: what it did, and
    /// how far that got, are saved together).
    pub fn in_transaction<T>(&self, f: impl FnOnce(&Transaction) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        let done = f(&tx)?;
        tx.commit()?;
        Ok(done)
    }

    /// See the field: hold it while changing a playlist file.
    pub(crate) fn playlist_files(&self) -> MutexGuard<'_, ()> {
        self.playlist_files.lock().unwrap_or_else(PoisonError::into_inner)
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
    /// (`force` re-reads every file even if size/mtime are unchanged). Always ends with a
    /// [`LibraryEvent::ScanFinished`] or a [`LibraryEvent::ScanFailed`].
    pub fn reconcile(&self, force: bool) -> anyhow::Result<Report> {
        self.emit(LibraryEvent::ScanStarted);
        let t = std::time::Instant::now();
        let report = contained(|| self.reconcile_all(force)).inspect_err(|e| self.emit(LibraryEvent::ScanFailed(format!("{e:#}"))))?;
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

/// Run `f`, a panic in it as an error: the thread it runs on has more to do, or someone
/// waiting to hear how it went.
pub fn contained<T>(f: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong inside Vinile")))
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

    fn empty_library() -> (tempfile::TempDir, Arc<Library>, Receiver<LibraryEvent>) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Music");
        std::fs::create_dir_all(&root).unwrap();
        let (lib, rx) = Library::open(&root, AppPaths::under(&t.path().join("app")), Options::default()).unwrap();
        (t, lib, rx)
    }

    #[test]
    fn a_scan_that_fails_says_so() {
        let (_t, lib, rx) = empty_library();
        lib.reconcile(false).unwrap();
        assert!(matches!(rx.try_iter().last(), Some(LibraryEvent::ScanFinished(_))));
        lib.writer().execute_batch("ALTER TABLE tracks RENAME TO gone").unwrap();
        assert!(lib.reconcile(false).is_err());
        assert!(matches!(rx.try_iter().last(), Some(LibraryEvent::ScanFailed(why)) if why.contains("tracks")));
        // And works again once what was wrong is.
        lib.writer().execute_batch("ALTER TABLE gone RENAME TO tracks").unwrap();
        lib.reconcile(false).unwrap();
        assert!(matches!(rx.try_iter().last(), Some(LibraryEvent::ScanFinished(_))));
    }

    #[test]
    fn a_panic_while_writing_leaves_the_library_working() {
        let (_t, lib, _rx) = empty_library();
        let r = contained(|| -> anyhow::Result<()> {
            let _files = lib.playlist_files();
            let mut conn = lib.writer();
            let tx = conn.transaction()?;
            tx.execute("INSERT INTO artists(name, norm) VALUES ('A', 'a')", [])?;
            panic!("half-way");
        });
        assert!(r.is_err());
        let n: i64 = lib.writer().query_row("SELECT COUNT(*) FROM artists", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "what was half done is undone");
        lib.reconcile(false).unwrap();
        let id = lib.create_playlist("Road", &[]).unwrap();
        lib.rename_playlist(id, "Trip").unwrap();
    }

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
