//! The phone's copies of the songs, and the pictures.
//!
//! The computer decides which songs are there and in which version. A copy deleted on the phone
//! by something else is only noted as missing: it isn't copied again until asked for, and the
//! computer isn't told. A file here that Vinile didn't put there is never written over.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use vinile_library::Library;
use vinile_library::artwork::SIZES;
use xxhash_rust::xxh3::xxh3_64;

/// Names of copies under way: hidden, and with the ending of the song (Android refuses others).
const PART: &str = ".vinile-part ";
/// Kept free on the phone.
pub const KEEP_FREE: u64 = 1_000_000_000;
/// Pictures asked for at once (they are small: one by one, the waiting would take longer).
const PICTURES: usize = 48;

/// How a sync's copying went.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub copied: usize,
    pub bytes: u64,
    pub renamed: usize,
    pub removed: usize,
    pub pictures: usize,
    /// Deleted on the phone by something else, and not copied again.
    pub missing: usize,
    /// Changed or gone on the computer meanwhile: for the next sync.
    pub later: usize,
    /// (path, why)
    pub failed: Vec<(String, String)>,
    /// Nothing was copied or removed: bytes needed (with what stays free), bytes free.
    pub no_space: Option<(u64, u64)>,
}

/// A song as the computer has it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Wanted {
    pub path: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub audio_id: Option<String>,
    /// Its name here (set by [`plan`]).
    pub local: String,
}

#[derive(Debug, Clone)]
pub(crate) enum Job {
    Song(Wanted),
    Pictures(Vec<String>),
}

struct Copy {
    path: String,
    local: String,
    size: i64,
    mtime_ns: i64,
    audio_id: Option<String>,
    missing: bool,
}

pub(crate) const TABLE: &str = "
CREATE TABLE files (
    path        TEXT PRIMARY KEY,   -- on the computer, relative to its music folder
    local       TEXT NOT NULL,      -- here, relative to the phone's
    size        INTEGER NOT NULL,
    mtime_ns    INTEGER NOT NULL,
    audio_id    TEXT,
    missing     INTEGER NOT NULL DEFAULT 0
);";

fn copies(db: &Connection) -> rusqlite::Result<Vec<Copy>> {
    let mut q = db.prepare("SELECT path, local, size, mtime_ns, audio_id, missing FROM files ORDER BY path")?;
    q.query_map([], |r| Ok(Copy { path: r.get(0)?, local: r.get(1)?, size: r.get(2)?, mtime_ns: r.get(3)?, audio_id: r.get(4)?, missing: r.get(5)? }))?.collect()
}

pub(crate) fn save(db: &Connection, w: &Wanted) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO files(path, local, size, mtime_ns, audio_id, missing) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
        params![w.path, w.local, w.size, w.mtime_ns, w.audio_id],
    )?;
    Ok(())
}

/// What to copy and what to remove.
pub(crate) struct Plan {
    pub songs: Vec<Wanted>,
    /// Bytes to copy.
    pub need: u64,
    /// (path, name here)
    pub remove: Vec<(String, String)>,
    /// Bytes that removing them frees.
    pub freed: u64,
    pub renamed: usize,
    pub missing: usize,
    /// Songs that are here as they should be, and their bytes.
    pub kept: (usize, u64),
}

/// Storage that phones share between apps keeps times less exactly than the computer does.
fn same_time(a: i64, b: i64) -> bool {
    a.abs_diff(b) < 2_000_000_000
}

fn mtime_ns(m: &fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i64)
}

/// A name that Android's shared storage takes: no characters it refuses, nothing hidden, and
/// never outside the folder.
fn allowed(path: &str) -> String {
    let parts = path.split('/').filter(|p| !p.is_empty()).map(|p| {
        let p: String = p.chars().map(|c| if matches!(c, '"' | '*' | ':' | '<' | '>' | '?' | '\\' | '|') || c.is_control() { '_' } else { c }).collect();
        let p = p.trim_end_matches(['.', ' ']);
        if p.is_empty() || p.starts_with('.') { format!("_{}", p.trim_start_matches('.')) } else { p.to_string() }
    });
    parts.collect::<Vec<_>>().join("/")
}

/// Names that differ only in case are one file there.
fn folded(local: &str) -> String {
    vinile_library::sync::nfc(local).to_lowercase()
}

/// A name for a song that nothing else has.
fn free_name(music: &Path, path: &str, taken: &HashSet<String>) -> String {
    let name = allowed(path);
    let (stem, ext) = name.rsplit_once('.').map_or((name.as_str(), String::new()), |(s, e)| (s, format!(".{e}")));
    let all = std::iter::once(name.clone()).chain((2..).map(|n| format!("{stem} ({n}){ext}")));
    all.into_iter().find(|n| !taken.contains(&folded(n)) && music.join(n).symlink_metadata().is_err()).unwrap_or(name)
}

/// Compare what the computer wants here with what is here. Follows renames, and notes copies
/// that are gone.
pub(crate) fn plan(db: &Connection, music: &Path, mut wanted: Vec<Wanted>) -> anyhow::Result<Plan> {
    anyhow::ensure!(music.is_dir(), "the phone's music folder isn't there");
    remove_parts(music);
    let there = |local: &str| fs::symlink_metadata(music.join(local)).ok().filter(|m| m.is_file());
    let names: HashSet<String> = wanted.iter().map(|w| w.path.clone()).collect();
    let mut have: HashMap<String, Copy> = copies(db)?.into_iter().map(|c| (c.path.clone(), c)).collect();
    let mut taken: HashSet<String> = have.values().map(|c| folded(&c.local)).collect();
    let mut plan = Plan { songs: Vec::new(), need: 0, remove: Vec::new(), freed: 0, renamed: 0, missing: 0, kept: (0, 0) };
    // Copies whose song isn't there by that name any more, by what they hold.
    let mut moved: HashMap<(String, i64, i64), Vec<String>> = HashMap::new();
    for c in have.values().filter(|c| !names.contains(&c.path)) {
        if let Some(a) = &c.audio_id {
            moved.entry((a.clone(), c.size, c.mtime_ns)).or_default().push(c.path.clone());
        }
    }
    let keep = |plan: &mut Plan, w: &Wanted| {
        plan.kept.0 += 1;
        plan.kept.1 += w.size as u64;
    };
    for w in &mut wanted {
        if let Some(c) = have.get(&w.path) {
            let gone = there(&c.local).is_none();
            if gone != c.missing {
                db.execute("UPDATE files SET missing = ?2 WHERE path = ?1", params![c.path, gone])?;
            }
            w.local = c.local.clone();
            if gone {
                plan.missing += 1;
            } else if (c.size, c.mtime_ns) != (w.size, w.mtime_ns) {
                plan.songs.push(w.clone());
            } else {
                keep(&mut plan, w);
            }
            continue;
        }
        // Put in place, but cut off before it was noted.
        let plain = allowed(&w.path);
        if !taken.contains(&folded(&plain))
            && let Some(m) = there(&plain)
            && m.len() as i64 == w.size
            && same_time(mtime_ns(&m), w.mtime_ns)
        {
            w.local = plain;
            taken.insert(folded(&w.local));
            save(db, w)?;
            keep(&mut plan, w);
            continue;
        }
        w.local = free_name(music, &w.path, &taken);
        let same = w.audio_id.as_ref().and_then(|a| moved.get_mut(&(a.clone(), w.size, w.mtime_ns))).and_then(Vec::pop);
        if let Some(old) = same.and_then(|p| have.remove(&p)) {
            let gone = there(&old.local).is_none();
            if gone {
                // Missing under its old name, so missing under this one.
                plan.missing += 1;
            } else {
                make_parent(music, &w.local)?;
                fs::rename(music.join(&old.local), music.join(&w.local))?;
                tidy(music, &old.local);
                keep(&mut plan, w);
            }
            taken.remove(&folded(&old.local));
            taken.insert(folded(&w.local));
            db.execute("DELETE FROM files WHERE path = ?1", [&old.path])?;
            save(db, w)?;
            db.execute("UPDATE files SET missing = ?2 WHERE path = ?1", params![w.path, gone])?;
            plan.renamed += 1;
            continue;
        }
        taken.insert(folded(&w.local));
        plan.songs.push(w.clone());
    }
    plan.need = plan.songs.iter().map(|w| w.size as u64).sum();
    for c in have.into_values().filter(|c| !names.contains(&c.path)) {
        plan.freed += there(&c.local).map_or(0, |m| m.len());
        plan.remove.push((c.path, c.local));
    }
    plan.remove.sort();
    Ok(plan)
}

fn make_parent(music: &Path, local: &str) -> io::Result<()> {
    music.join(local).parent().map_or(Ok(()), fs::create_dir_all)
}

/// Remove the folders a file leaves empty.
fn tidy(music: &Path, local: &str) {
    let mut dir = Path::new(local).parent();
    while let Some(d) = dir.filter(|d| !d.as_os_str().is_empty()) {
        if fs::remove_dir(music.join(d)).is_err() {
            break;
        }
        dir = d.parent();
    }
}

/// What a copy that was cut off left.
fn remove_parts(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            remove_parts(&e.path());
        } else if e.file_name().to_string_lossy().starts_with(PART) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Remove copies that aren't wanted any more.
pub(crate) fn remove(db: &Connection, music: &Path, list: &[(String, String)], report: &mut Report) -> anyhow::Result<()> {
    for (path, local) in list {
        match fs::remove_file(music.join(local)) {
            Ok(()) => report.removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                report.failed.push((path.clone(), e.to_string()));
                continue;
            }
        }
        db.execute("DELETE FROM files WHERE path = ?1", [path])?;
        tidy(music, local);
    }
    Ok(())
}

/// A song under way: written under a hidden name, and given its own once it is whole.
pub(crate) struct Part {
    file: File,
    tmp: PathBuf,
    done: PathBuf,
    mtime_ns: i64,
}

impl Part {
    pub fn new(music: &Path, w: &Wanted) -> io::Result<Part> {
        make_parent(music, &w.local)?;
        let done = music.join(&w.local);
        let ext = Path::new(&w.local).extension().map_or_else(String::new, |e| format!(".{}", e.to_string_lossy()));
        let tmp = done.with_file_name(format!("{PART}{:016x}{ext}", xxh3_64(w.path.as_bytes())));
        Ok(Part { file: File::create(&tmp)?, tmp, done, mtime_ns: w.mtime_ns })
    }

    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }

    pub fn finish(self) -> io::Result<()> {
        self.file.set_modified(UNIX_EPOCH + Duration::from_nanos(self.mtime_ns.max(0) as u64))?;
        self.file.sync_data()?;
        fs::rename(&self.tmp, &self.done)
    }
}

impl Drop for Part {
    /// Nothing is left of one that wasn't finished (after a rename there is nothing to find).
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.tmp);
    }
}

/// Where a picture is, by its name between the two sides ("art/…", "banner/…", "cover/…").
pub(crate) fn picture(art: &Path, banners: &Path, covers: &Path, name: &str) -> Option<PathBuf> {
    let (kind, file) = name.split_once('/')?;
    if file.is_empty() || file.starts_with('.') || file.contains(['/', '\\']) {
        return None;
    }
    match kind {
        "art" => Some(art.join(file)),
        // With when it was fetched in front: the file keeps its name when it is fetched again.
        "banner" => Some(banners.join(file.split_once('-').filter(|(at, _)| at.parse::<i64>().is_ok())?.1)),
        "cover" => Some(covers.join(file)),
        _ => None,
    }
}

/// Every picture a library shows.
pub(crate) fn pictures(c: &Connection) -> rusqlite::Result<HashSet<String>> {
    let list = |sql: &str| -> rusqlite::Result<Vec<String>> { c.prepare(sql)?.query_map([], |r| r.get(0))?.collect() };
    let mut all: HashSet<String> = HashSet::new();
    for hash in list("SELECT hash FROM artwork")? {
        all.extend(SIZES.iter().map(|s| format!("art/{hash}-{s}.jpg")));
    }
    all.extend(list("SELECT fetched_at || '-' || banner FROM artist_images WHERE banner != ''")?.into_iter().map(|f| format!("banner/{f}")));
    all.extend(list("SELECT file FROM playlist_covers")?.into_iter().map(|f| format!("cover/{f}")));
    Ok(all)
}

/// The pictures not here yet, in groups. Those nothing shows any more are removed.
pub(crate) fn lacking(lib: &Library, covers: &Path) -> anyhow::Result<Vec<Job>> {
    let (art, banners) = (lib.paths().cache.join("art"), lib.paths().cache.join("artist-banners"));
    let wanted = pictures(&lib.reader()?)?;
    let mut here: HashSet<String> = HashSet::new();
    for (kind, dir) in [("art", &art), ("banner", &banners), ("cover", &covers.to_path_buf())] {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = format!("{kind}/{}", e.file_name().to_string_lossy());
            // The blurred covers are made here.
            if wanted.contains(&name) || name.ends_with("-blur.jpg") {
                here.insert(name);
            } else {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    let mut lack: Vec<String> = wanted.into_iter().filter(|n| !here.contains(n)).collect();
    lack.sort();
    Ok(lack.chunks(PICTURES).map(|c| Job::Pictures(c.to_vec())).collect())
}

/// How far the copying is.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Copying {
    /// Songs that are here, of those there will be, and their bytes.
    pub songs: usize,
    pub of_songs: usize,
    pub bytes: u64,
    pub of_bytes: u64,
    /// Songs that this sync copies.
    pub new: usize,
}

/// The copying of one sync, shared by its connections.
pub(crate) enum Next {
    Copy(Job),
    /// Others are still copying.
    Wait,
    Nothing,
}

pub(crate) struct Work {
    /// As it was when it began.
    start: Copying,
    inner: Mutex<Inner>,
    changed: Condvar,
}

struct Inner {
    queue: VecDeque<Job>,
    active: usize,
    report: Report,
}

impl Work {
    pub fn new(jobs: Vec<Job>, report: Report, start: Copying) -> Work {
        Work { start, inner: Mutex::new(Inner { queue: jobs.into(), active: 0, report }), changed: Condvar::new() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next thing to copy. `wait`: until nobody has anything left, since a connection that
    /// breaks gives its own back; but not longer than this at a time.
    pub fn take(&self, wait: Option<Duration>) -> Next {
        let mut w = self.lock();
        loop {
            if let Some(j) = w.queue.pop_front() {
                w.active += 1;
                return Next::Copy(j);
            }
            let Some(wait) = wait.filter(|_| w.active > 0) else { return Next::Nothing };
            let (inner, late) = self.changed.wait_timeout(w, wait).unwrap_or_else(PoisonError::into_inner);
            w = inner;
            if late.timed_out() && w.queue.is_empty() && w.active > 0 {
                return Next::Wait;
            }
        }
    }

    pub fn done(&self, note: impl FnOnce(&mut Report)) {
        let mut w = self.lock();
        w.active -= 1;
        note(&mut w.report);
        self.changed.notify_all();
    }

    pub fn give_back(&self, job: Job) {
        let mut w = self.lock();
        w.active -= 1;
        w.queue.push_front(job);
        self.changed.notify_all();
    }

    /// Nothing more is to be copied.
    pub fn stop(&self) {
        self.lock().queue.clear();
        self.changed.notify_all();
    }

    pub fn report(&self) -> Report {
        self.lock().report.clone()
    }

    pub fn copying(&self) -> Copying {
        let r = &self.lock().report;
        Copying { songs: self.start.songs + r.copied, bytes: self.start.bytes + r.bytes, ..self.start }
    }
}

/// Bytes free where `dir` is.
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` ends in a NUL, and `s` is only read after the call says it filled it in.
    let s = unsafe {
        if libc::statvfs(path.as_ptr(), s.as_mut_ptr()) != 0 {
            return None;
        }
        s.assume_init()
    };
    #[allow(clippy::unnecessary_cast)] // u32 on some systems
    Some(s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_android_takes() {
        assert_eq!(allowed("Artist/Album/01 - Song.flac"), "Artist/Album/01 - Song.flac");
        assert_eq!(allowed("What?/A: B.mp3"), "What_/A_ B.mp3");
        assert_eq!(allowed("Etc./x.mp3"), "Etc/x.mp3");
        assert_eq!(allowed("../../x.mp3"), "_/_/x.mp3");
        assert_eq!(allowed("/etc/.hidden.mp3"), "etc/_hidden.mp3");
    }

    #[test]
    fn a_name_is_never_someone_elses() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.mp3"), b"not ours").unwrap();
        let taken = HashSet::from([folded("B.mp3")]);
        assert_eq!(free_name(t.path(), "a.mp3", &taken), "a (2).mp3");
        assert_eq!(free_name(t.path(), "b.mp3", &taken), "b (2).mp3", "the same name to Android");
        assert_eq!(free_name(t.path(), "c.mp3", &taken), "c.mp3");
    }

    #[test]
    fn only_pictures_can_be_asked_for() {
        let p = |n| picture(Path::new("/a"), Path::new("/b"), Path::new("/c"), n);
        assert_eq!(p("art/x-300.jpg"), Some("/a/x-300.jpg".into()));
        assert_eq!(p("cover/road.jpg"), Some("/c/road.jpg".into()));
        assert_eq!(p("banner/1767-12.jpg"), Some("/b/12.jpg".into()));
        for bad in ["banner/12.jpg", "art/../../library.db", "art/", "secret/x", "x.jpg", "art/.x", "art/a\\b"] {
            assert_eq!(p(bad), None, "{bad}");
        }
    }

    #[test]
    fn space_can_be_told() {
        assert!(free_space(Path::new("/")).unwrap() > 0);
        assert_eq!(free_space(Path::new("/nowhere at all")), None);
    }
}
