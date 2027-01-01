//! Bringing the database in line with the files on disk — used both by full reconciles
//! (startup, "Rescan") and by the live watcher (small batches of changed paths).

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use rusqlite::{params, OptionalExtension, Transaction};
use vinile_playlists::{location_for, resolve_location, Playlist};
use xxhash_rust::xxh3::xxh3_64;

use crate::LibraryEvent;

use unicode_normalization::UnicodeNormalization;

use crate::artwork::{self, ArtInfo};
use crate::model::{self, Credit};
use crate::tags::{self, TrackMeta};
use crate::{identity, Library};

pub const AUDIO_EXTS: [&str; 7] = ["mp3", "m4a", "mp4", "flac", "ogg", "oga", "wav"];
pub const PLAYLIST_EXTS: [&str; 2] = ["m3u8", "m3u"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Audio,
    Playlist,
}

pub fn kind_of(path: &Path) -> Option<Kind> {
    let name = path.file_name()?.to_str()?;
    if is_ignored_name(name) {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if AUDIO_EXTS.contains(&ext.as_str()) {
        Some(Kind::Audio)
    } else if PLAYLIST_EXTS.contains(&ext.as_str()) {
        Some(Kind::Playlist)
    } else {
        None
    }
}

/// The songs and playlists in a folder and those below it.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(folder)
        .follow_links(true)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && kind_of(e.path()).is_some())
        .map(|e| e.into_path())
        .collect()
}

/// Hidden files, our own temp files, and partial downloads/sync temporaries.
pub fn is_ignored_name(name: &str) -> bool {
    name.starts_with('.')
        || name.ends_with('~')
        || [".part", ".tmp", ".crdownload", ".partial", ".!qB"].iter().any(|s| name.ends_with(s))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub size: i64,
    pub mtime_ns: i64,
    pub inode: i64,
    pub created: i64,
}

pub(crate) fn stat(path: &Path) -> Option<Stat> {
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() {
        return None;
    }
    let mtime_ns = m.mtime() * 1_000_000_000 + m.mtime_nsec();
    let created = m
        .created()
        .ok()
        .and_then(|c| c.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(m.mtime());
    Some(Stat { size: m.len() as i64, mtime_ns, inode: m.ino() as i64, created })
}

/// Unicode-normalised (NFC) form of a relative path: playlists and filenames may encode the
/// same accented name differently (composed "é" vs "e" + combining accent).
pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[derive(Debug, Default, Clone)]
pub struct Report {
    pub added: Vec<i64>,
    pub updated: Vec<i64>,
    pub missing: Vec<i64>,
    pub restored: Vec<i64>,
    /// (track id, old relative path, new relative path)
    pub renamed: Vec<(i64, String, String)>,
    pub unchanged: usize,
    pub playlists_changed: Vec<i64>,
    pub playlists_removed: Vec<String>,
    pub playlists_repaired: Vec<String>,
    /// Files replaced by a new version (strong matches, done during this scan).
    pub replaced: Vec<crate::replace::Replacement>,
    /// Missing tracks that may have a new version since this scan (weaker matches, for you
    /// to look at in Insights).
    pub suggested: Vec<i64>,
    pub errors: Vec<(String, String)>,
    /// Paths that exist but could not be read (possibly still being written).
    pub retry: Vec<PathBuf>,
    pub elapsed_ms: u128,
}

impl Report {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.updated.is_empty()
            && self.missing.is_empty()
            && self.restored.is_empty()
            && self.renamed.is_empty()
            && self.replaced.is_empty()
            && self.playlists_changed.is_empty()
            && self.playlists_removed.is_empty()
    }
}

struct Scanned {
    rel: String,
    stat: Stat,
    meta: TrackMeta,
    audio_id: Option<String>,
    art: Option<(String, Option<ArtInfo>)>,
}

impl Library {
    pub(crate) fn rel(&self, abs: &Path) -> Option<String> {
        let rel = abs.strip_prefix(&self.root).ok()?;
        Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
    }

    pub(crate) fn abs(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// Walk the whole library and apply every difference.
    /// A folder that was moved or deleted whole, in place of what was in it: its songs and
    /// playlists, those that are there now and those that were. (Of a file that isn't ours,
    /// nothing.)
    pub(crate) fn in_folder(&self, folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
        // (With the music folder itself gone, its drive is likely gone with it. That is for a
        // scan to say, not for an event.)
        let Some(rel) = self.rel(folder).filter(|r| !r.is_empty() && self.root.is_dir()) else { return Ok(Vec::new()) };
        if folder.symlink_metadata().is_ok_and(|m| m.is_file()) || rel.split('/').any(|part| part.starts_with('.')) {
            return Ok(Vec::new());
        }
        let mut paths = files_in(folder);
        let conn = self.writer();
        // ('0' comes right after '/'.)
        let mut q = conn.prepare(
            "SELECT path FROM tracks WHERE path > ?1 || '/' AND path < ?1 || '0' AND missing_since IS NULL
             UNION ALL SELECT path FROM playlists WHERE path > ?1 || '/' AND path < ?1 || '0'",
        )?;
        let known: Vec<String> = q.query_map([&rel], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let here: HashSet<PathBuf> = paths.iter().cloned().collect();
        paths.extend(known.iter().map(|r| self.abs(r)).filter(|p| !here.contains(p)));
        Ok(paths)
    }

    pub(crate) fn reconcile_all(&self, force: bool) -> anyhow::Result<Report> {
        let mut paths = files_in(&self.root);
        // Everything the DB knows about, so vanished files are noticed too.
        {
            let conn = self.writer();
            let mut q = conn.prepare("SELECT path FROM tracks UNION ALL SELECT path FROM playlists")?;
            let known: Vec<String> = q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
            let on_disk: HashSet<PathBuf> = paths.iter().cloned().collect();
            paths.extend(known.iter().map(|r| self.abs(r)).filter(|p| !on_disk.contains(p)));
        }
        self.apply(&paths, force)
    }

    /// Tags, audio identity and artwork of one changed file (run in parallel, outside the DB lock).
    fn scan_one(
        &self,
        rel: &str,
        abs: &Path,
        st: &Stat,
        known_art: &HashSet<String>,
        claimed: &Mutex<HashSet<String>>,
    ) -> Result<Scanned, (PathBuf, String)> {
        let mut meta = tags::read(abs).map_err(|e| (abs.to_path_buf(), e.to_string()))?;
        let audio_id = identity::audio_id(abs).ok();
        // The cover's bytes are only needed here (hashed, and rendered into the cache when new):
        // kept until the scan writes, a first scan of 20,000 tracks held 1.5 GB of them.
        let art = meta.cover.take().map(|bytes| {
            let hash = artwork::hash_bytes(&bytes);
            let needs = (!known_art.contains(&hash) || !self.art.is_complete(&hash))
                && claimed.lock().unwrap().insert(hash.clone());
            let info = if needs {
                match self.art.render(&hash, &bytes) {
                    Ok(i) => Some(i),
                    Err(e) => {
                        tracing::warn!("artwork for {rel}: {e}");
                        None
                    }
                }
            } else {
                None
            };
            (hash, info)
        });
        Ok(Scanned { rel: rel.to_string(), stat: *st, meta, audio_id, art })
    }

    /// Apply the current state of `paths` (existing or not) to the database.
    pub(crate) fn apply(&self, paths: &[PathBuf], force: bool) -> anyhow::Result<Report> {
        let started = Instant::now();
        let mut report = Report::default();

        // 1. Classify.
        let mut audio_present: Vec<(String, PathBuf, Stat)> = Vec::new();
        let mut audio_gone: Vec<String> = Vec::new();
        let mut playlist_paths: Vec<(String, PathBuf, Option<Stat>)> = Vec::new();
        let mut seen = HashSet::new();
        for p in paths {
            let Some(rel) = self.rel(p) else { continue };
            if !seen.insert(rel.clone()) {
                continue;
            }
            // An ignored file is treated as gone (hidden, history kept).
            let st = if self.is_ignored(&rel) { None } else { stat(p) };
            match kind_of(p) {
                Some(Kind::Audio) => match st {
                    Some(s) => audio_present.push((rel, p.clone(), s)),
                    None => audio_gone.push(rel),
                },
                Some(Kind::Playlist) => playlist_paths.push((rel, p.clone(), st)),
                None => {}
            }
        }

        // 2. Which present files changed? (stat compare against the DB)
        let known: HashMap<String, (i64, i64, i64, i64, bool)> = {
            let conn = self.writer();
            let mut q = conn.prepare("SELECT path, id, size, mtime_ns, inode, missing_since IS NOT NULL FROM tracks")?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))))?;
            rows.collect::<Result<_, _>>()?
        };
        let changed: Vec<&(String, PathBuf, Stat)> = audio_present
            .iter()
            .filter(|(rel, _, s)| match known.get(rel) {
                Some(&(_, size, mtime, inode, missing)) => {
                    force || missing || size != s.size || mtime != s.mtime_ns || inode != s.inode
                }
                None => true,
            })
            .collect();
        report.unchanged = audio_present.len() - changed.len();

        // 3. Read tags, identity and artwork in parallel (outside the DB lock).
        let known_art: HashSet<String> = {
            let conn = self.writer();
            let mut q = conn.prepare("SELECT hash FROM artwork")?;
            q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
        };
        let claimed: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
        // Progress, for scans with many files to read (about every 1%).
        let total = changed.len();
        let (read, every) = (std::sync::atomic::AtomicUsize::new(0), (total / 100).max(10));
        // The last count reported: reports leave in order, never going back.
        let reported = Mutex::new(0usize);
        let tell = total >= 50;
        if tell {
            self.emit(LibraryEvent::ScanProgress { done: 0, total });
        }
        let results: Vec<Result<Scanned, (PathBuf, String)>> = changed
            .par_iter()
            .map(|(rel, abs, st)| {
                // A panic in a tag or image library (a damaged file can trip one) fails this
                // file only; the scan goes on.
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.scan_one(rel, abs, st, &known_art, &claimed)))
                    .unwrap_or_else(|_| Err((abs.clone(), "could not be read (the file looks damaged)".to_string())));
                let n = read.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if tell && (n % every == 0 || n == total) {
                    let mut last = reported.lock().unwrap();
                    if n > *last {
                        *last = n;
                        self.emit(LibraryEvent::ScanProgress { done: n, total });
                    }
                }
                r
            })
            .collect();
        let mut scanned = Vec::new();
        for r in results {
            match r {
                Ok(s) => scanned.push(s),
                Err((p, e)) => {
                    report.errors.push((p.display().to_string(), e));
                    report.retry.push(p);
                }
            }
        }

        let read_ms = started.elapsed().as_millis();

        // 4. Write.
        let now = now();
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        let mut ctx = WriteCtx::default();

        // Vanished files become "missing" (kept, so history and playlists survive).
        let mut gone_ids: HashMap<String, i64> = HashMap::new();
        for rel in &audio_gone {
            if let Some(&(id, _, _, _, missing)) = known.get(rel) {
                gone_ids.insert(rel.clone(), id);
                // (Not one that got another path since it was looked up.)
                if !missing && tx.execute("UPDATE tracks SET missing_since = ?1 WHERE id = ?2 AND path = ?3", params![now, id, rel])? > 0 {
                    report.missing.push(id);
                }
            }
        }

        // Artwork rows first: tracks sharing a cover may come before the one that rendered it.
        for s in &scanned {
            if let Some((hash, Some(info))) = &s.art {
                tx.execute(
                    "INSERT OR REPLACE INTO artwork(hash, width, height, tint, accent) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![hash, info.width, info.height, crate::palette::Palette::hex(info.palette.tint), crate::palette::Palette::hex(info.palette.accent)],
                )?;
            }
        }
        for s in &scanned {
            // (As it is now: a scan and the watcher can both have found this file new.)
            let existing: Option<(i64, bool)> = tx
                .prepare_cached("SELECT id, missing_since IS NOT NULL FROM tracks WHERE path = ?1")?
                .query_row([&s.rel], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let id = match existing {
                Some((id, was_missing)) => {
                    write_track(&tx, &mut ctx, Some(id), s, now)?;
                    if was_missing {
                        report.restored.push(id);
                    } else {
                        report.updated.push(id);
                    }
                    id
                }
                None => {
                    // A rename/move: same audio as a row whose file vanished.
                    let renamed_from: Option<(i64, String)> = match &s.audio_id {
                        Some(aid) => tx
                            .query_row(
                                "SELECT id, path FROM tracks WHERE audio_id = ?1 AND missing_since IS NOT NULL ORDER BY missing_since DESC LIMIT 1",
                                [aid],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .optional()?,
                        None => None,
                    };
                    match renamed_from {
                        Some((id, old)) => {
                            write_track(&tx, &mut ctx, Some(id), s, now)?;
                            report.missing.retain(|m| *m != id);
                            report.renamed.push((id, old, s.rel.clone()));
                            id
                        }
                        None => {
                            let id = write_track(&tx, &mut ctx, None, s, now)?;
                            report.added.push(id);
                            id
                        }
                    }
                }
            };
            let _ = id;
        }

        // Files replaced by a new version (an MP3 by a FLAC): strong matches between a track
        // whose file just went missing and a new one (or the other way round) keep the track.
        if !report.missing.is_empty() || !report.added.is_empty() {
            let just_missing: HashSet<i64> = report.missing.iter().copied().collect();
            let just_added: HashSet<i64> = report.added.iter().copied().collect();
            for (m, p) in crate::replace::strong_pairs(&tx, &just_missing, &just_added)? {
                let r = crate::replace::take_over_tx(&tx, m, p, crate::replace::How::Auto)?;
                report.missing.retain(|x| *x != m);
                report.added.retain(|x| *x != p);
                report.updated.retain(|x| *x != p);
                report.replaced.push(r);
            }
            for sg in crate::Library::replacement_suggestions(&tx)? {
                if just_missing.contains(&sg.missing) || sg.candidates.iter().any(|c| just_added.contains(c)) {
                    report.suggested.push(sg.missing);
                }
            }
        }
        cleanup_orphans(&tx)?;
        tx.commit()?;
        drop(conn);

        // 5. Playlists: re-parse changed files, repair renamed entries, re-resolve.
        if (!report.renamed.is_empty() || !report.replaced.is_empty()) && self.options().auto_repair_playlists {
            let mut moves = report.renamed.clone();
            moves.extend(report.replaced.iter().map(|r| (r.track_id, r.old_path.clone(), r.new_path.clone())));
            let fixed = self.repair_playlists(&moves, &mut playlist_paths)?;
            let conn = self.writer();
            for r in &mut report.replaced {
                r.playlists = fixed.iter().filter(|(_, _, ids)| ids.contains(&r.track_id)).map(|(rel, _, _)| rel.clone()).collect();
                crate::replace::save_playlists(&conn, r.id, &r.playlists)?;
            }
            drop(conn);
            let renamed: HashSet<i64> = report.renamed.iter().map(|(id, _, _)| *id).collect();
            report.playlists_repaired =
                fixed.into_iter().filter(|(_, _, ids)| ids.iter().any(|i| renamed.contains(i))).map(|(_, title, _)| title).collect();
        }
        self.sync_playlists(&playlist_paths, force, &mut report)?;
        if !report.added.is_empty() || !report.renamed.is_empty() || !report.restored.is_empty() {
            self.resolve_dangling_entries(&mut report)?;
        }

        report.elapsed_ms = started.elapsed().as_millis();
        if total > 0 {
            tracing::debug!("{total} files read in {read_ms} ms, written in {} ms", report.elapsed_ms - read_ms);
        }
        Ok(report)
    }

    pub(crate) fn sync_playlists(
        &self,
        playlist_paths: &[(String, PathBuf, Option<Stat>)],
        force: bool,
        report: &mut Report,
    ) -> anyhow::Result<()> {
        if playlist_paths.is_empty() {
            return Ok(());
        }
        let _files = self.playlist_files();
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        // A file renamed by another program is still the same playlist (its cover, where it was
        // left, what a phone calls it): one that went and one that came, with the same content,
        // or edited as well, but with the same title inside and songs in common.
        let gone: Vec<&String> = playlist_paths.iter().filter(|(_, _, st)| st.is_none()).map(|(rel, _, _)| rel).collect();
        for edited in [false, true] {
            if gone.is_empty() {
                break;
            }
            for (rel, abs, _) in playlist_paths.iter().filter(|(_, _, st)| st.is_some()) {
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM playlists WHERE path = ?1)", [rel], |r| r.get(0))? {
                    continue;
                }
                let Ok(bytes) = std::fs::read(abs) else { continue };
                let hash = format!("{:016x}", xxh3_64(&bytes));
                let pl = Playlist::parse(&bytes);
                for old in &gone {
                    let row = tx.query_row("SELECT id, content_hash, title FROM playlists WHERE path = ?1", [old], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
                    });
                    let Some((id, old_hash, title)) = row.optional()? else { continue };
                    let same = if edited {
                        let mut q = tx.prepare("SELECT location FROM playlist_entries WHERE playlist_id = ?1")?;
                        let had: HashSet<String> = q.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
                        pl.title() == Some(&title) && pl.entries.iter().any(|e| had.contains(&e.location))
                    } else {
                        old_hash == hash
                    };
                    if !same {
                        continue;
                    }
                    // Read again below: entries and a title without `#PLAYLIST` follow the path.
                    tx.execute("UPDATE playlists SET path = ?1, content_hash = '' WHERE id = ?2", params![rel, id])?;
                    tx.execute("UPDATE OR REPLACE playlist_covers SET path = ?1 WHERE path = ?2", params![rel, old])?;
                    report.playlists_removed.push((*old).clone());
                    break;
                }
            }
        }
        for (rel, abs, st) in playlist_paths {
            let Some(st) = st else {
                if tx.execute("DELETE FROM playlists WHERE path = ?1", [rel])? > 0 {
                    report.playlists_removed.push(rel.clone());
                }
                continue;
            };
            let Ok(bytes) = std::fs::read(abs) else { continue };
            let mut hash = format!("{:016x}", xxh3_64(&bytes));
            let existing: Option<(i64, String)> = tx
                .query_row("SELECT id, content_hash FROM playlists WHERE path = ?1", [rel], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if !force && existing.as_ref().is_some_and(|(_, h)| *h == hash) {
                continue; // unchanged (or our own write)
            }
            let mut pl = Playlist::parse(&bytes);
            let dir = abs.parent().unwrap_or(&self.root);
            let mut st = *st;

            // Entries that only match a file after Unicode normalisation (composed vs decomposed
            // accents) are rewritten with the file's exact on-disk name, so other players, which
            // compare names byte for byte, find them too.
            if self.options().auto_repair_playlists {
                let mut fixed = 0;
                for e in &mut pl.entries {
                    let Some(target) = resolve_location(&e.location, dir).and_then(|p| self.rel(&p)) else { continue };
                    let actual: Option<String> = tx
                        .query_row(
                            "SELECT path FROM tracks WHERE path = ?1 OR path_nfc = ?2 ORDER BY path = ?1 DESC LIMIT 1",
                            params![target, nfc(&target)],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if let Some(actual) = actual.filter(|a| *a != target) {
                        e.location = location_for(&self.abs(&actual), dir);
                        fixed += 1;
                    }
                }
                if fixed > 0 {
                    let new = pl.to_bytes();
                    match vinile_playlists::write_atomic(abs, &new) {
                        Ok(()) => {
                            hash = format!("{:016x}", xxh3_64(&new));
                            st = stat(abs).unwrap_or(st);
                            tracing::info!("{rel}: rewrote {fixed} entries to the exact on-disk file names");
                            let title = pl.title().map(str::to_string).unwrap_or_else(|| rel.clone());
                            if !report.playlists_repaired.contains(&title) {
                                report.playlists_repaired.push(title);
                            }
                        }
                        // A folder Vinile may not write to, a full disk: the library follows the
                        // file as it is (its entries are matched below either way).
                        Err(e) => {
                            tracing::warn!("{rel}: could not be rewritten: {e}");
                            pl = Playlist::parse(&bytes);
                        }
                    }
                }
            }
            let title = pl
                .title()
                .map(str::to_string)
                .unwrap_or_else(|| abs.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
            let id = match existing {
                Some((id, _)) => {
                    tx.execute(
                        "UPDATE playlists SET title = ?1, mtime_ns = ?2, content_hash = ?3 WHERE id = ?4",
                        params![title, st.mtime_ns, hash, id],
                    )?;
                    tx.execute("DELETE FROM playlist_entries WHERE playlist_id = ?1", [id])?;
                    id
                }
                None => {
                    tx.execute(
                        "INSERT INTO playlists(path, title, mtime_ns, content_hash, uid) VALUES (?1, ?2, ?3, ?4, lower(hex(randomblob(16))))",
                        params![rel, title, st.mtime_ns, hash],
                    )?;
                    tx.last_insert_rowid()
                }
            };
            let mut ins = tx.prepare(
                "INSERT INTO playlist_entries(playlist_id, position, location, track_id)
                 VALUES (?1, ?2, ?3, (SELECT id FROM tracks WHERE path = ?4 OR path_nfc = ?5 ORDER BY path = ?4 DESC LIMIT 1))",
            )?;
            for (i, e) in pl.entries.iter().enumerate() {
                let target = resolve_location(&e.location, dir).and_then(|p| self.rel(&p)).unwrap_or_default();
                ins.execute(params![id, i as i64, e.location, target, nfc(&target)])?;
            }
            drop(ins);
            report.playlists_changed.push(id);
        }
        tx.commit()?;
        Ok(())
    }

    /// Entries that point at files the library did not have before (or that were restored).
    fn resolve_dangling_entries(&self, report: &mut Report) -> anyhow::Result<()> {
        let mut conn = self.writer();
        let tx = conn.transaction()?;
        let rows: Vec<(i64, i64, String, String)> = {
            let mut q = tx.prepare(
                "SELECT e.playlist_id, e.position, e.location, p.path FROM playlist_entries e
                 JOIN playlists p ON p.id = e.playlist_id WHERE e.track_id IS NULL",
            )?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?
        };
        let mut touched = HashSet::new();
        for (pid, pos, loc, pl_rel) in rows {
            let dir = self.abs(&pl_rel).parent().map(Path::to_path_buf).unwrap_or_else(|| self.root.clone());
            let Some(target) = resolve_location(&loc, &dir).and_then(|p| self.rel(&p)) else { continue };
            let n = tx.execute(
                "UPDATE playlist_entries SET track_id = (SELECT id FROM tracks WHERE path = ?1 OR path_nfc = ?4 LIMIT 1)
                 WHERE playlist_id = ?2 AND position = ?3 AND EXISTS (SELECT 1 FROM tracks WHERE path = ?1 OR path_nfc = ?4)",
                params![target, pid, pos, nfc(&target)],
            )?;
            if n > 0 {
                touched.insert(pid);
            }
        }
        tx.commit()?;
        for pid in touched {
            if !report.playlists_changed.contains(&pid) {
                report.playlists_changed.push(pid);
            }
        }
        Ok(())
    }

    /// Rewrite `.m3u8` entries that point at renamed/moved (or replaced) files. Returns the
    /// playlists rewritten: (path, title, the tracks whose entries changed). One that can't be
    /// written (a read-only folder) is left as it is; the others still follow.
    pub(crate) fn repair_playlists(
        &self,
        renamed: &[(i64, String, String)],
        playlist_paths: &mut Vec<(String, PathBuf, Option<Stat>)>,
    ) -> anyhow::Result<Vec<(String, String, Vec<i64>)>> {
        let map: HashMap<String, (i64, &str)> = renamed.iter().map(|(id, o, n)| (nfc(o), (*id, n.as_str()))).collect();
        let pls: Vec<String> = {
            let conn = self.writer();
            let mut q = conn.prepare("SELECT path FROM playlists")?;
            q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
        };
        let mut repaired = Vec::new();
        let _files = self.playlist_files();
        for rel in pls {
            let abs = self.abs(&rel);
            let Ok(bytes) = std::fs::read(&abs) else { continue };
            let mut pl = Playlist::parse(&bytes);
            let dir = abs.parent().unwrap_or(&self.root).to_path_buf();
            let mut ids = Vec::new();
            for e in &mut pl.entries {
                let Some(old_rel) = resolve_location(&e.location, &dir).and_then(|p| self.rel(&p)) else { continue };
                if let Some((id, new_rel)) = map.get(&nfc(&old_rel)) {
                    e.location = location_for(&self.abs(new_rel), &dir);
                    if !ids.contains(id) {
                        ids.push(*id);
                    }
                }
            }
            if !ids.is_empty() {
                if let Err(e) = vinile_playlists::write_atomic(&abs, &pl.to_bytes()) {
                    tracing::warn!("{rel}: could not be rewritten after files were renamed: {e}");
                    continue;
                }
                repaired.push((rel.clone(), pl.title().map(str::to_string).unwrap_or_else(|| rel.clone()), ids));
                if !playlist_paths.iter().any(|(r, _, _)| *r == rel) {
                    playlist_paths.push((rel.clone(), abs.clone(), stat(&abs)));
                } else if let Some(p) = playlist_paths.iter_mut().find(|(r, _, _)| *r == rel) {
                    p.2 = stat(&abs);
                }
            }
        }
        Ok(repaired)
    }
}

#[derive(Default)]
struct WriteCtx {
    artists: HashMap<String, i64>,
    genres: HashMap<String, i64>,
    albums: HashMap<String, i64>,
}

fn artist_id(tx: &Transaction, ctx: &mut WriteCtx, c: &Credit) -> rusqlite::Result<i64> {
    let n = model::norm(&c.name);
    if let Some(id) = ctx.artists.get(&n) {
        if let Some(mbid) = &c.mbid {
            tx.execute("UPDATE artists SET mbid = ?1 WHERE id = ?2 AND mbid IS NULL", params![mbid, id])?;
        }
        return Ok(*id);
    }
    tx.execute(
        "INSERT INTO artists(name, norm, mbid) VALUES (?1, ?2, ?3)
         ON CONFLICT(norm) DO UPDATE SET mbid = COALESCE(artists.mbid, excluded.mbid)",
        params![c.name, n, c.mbid],
    )?;
    let id: i64 = tx.query_row("SELECT id FROM artists WHERE norm = ?1", [&n], |r| r.get(0))?;
    ctx.artists.insert(n, id);
    Ok(id)
}

fn genre_id(tx: &Transaction, ctx: &mut WriteCtx, name: &str) -> rusqlite::Result<i64> {
    let n = model::norm(name);
    if let Some(id) = ctx.genres.get(&n) {
        return Ok(*id);
    }
    tx.execute("INSERT INTO genres(name, norm) VALUES (?1, ?2) ON CONFLICT(norm) DO NOTHING", params![name, n])?;
    let id: i64 = tx.query_row("SELECT id FROM genres WHERE norm = ?1", [&n], |r| r.get(0))?;
    ctx.genres.insert(n, id);
    Ok(id)
}

fn album_id(tx: &Transaction, ctx: &mut WriteCtx, m: &TrackMeta) -> rusqlite::Result<Option<i64>> {
    let Some(title) = m.album.as_deref() else { return Ok(None) };
    // Album artist: tag, else the first credited track artist.
    let aa_credit = m.album_artist_credits.first().or_else(|| m.credits.first()).cloned();
    let aa_display = m
        .album_artist_display
        .clone()
        .or_else(|| aa_credit.as_ref().map(|c| c.name.clone()))
        .unwrap_or_default();
    let key = model::album_key(title, &aa_display, m.compilation);
    let artist = match (&aa_credit, m.compilation) {
        (Some(c), false) => Some(artist_id(tx, ctx, c)?),
        _ => None,
    };
    let display = if m.compilation { model::VARIOUS_ARTISTS.to_string() } else { aa_display };
    if let Some(id) = ctx.albums.get(&key) {
        return Ok(Some(*id));
    }
    tx.execute(
        "INSERT INTO albums(key, title, artist_id, artist_display, compilation, mb_release_group_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(key) DO UPDATE SET title = excluded.title, artist_id = excluded.artist_id,
             artist_display = excluded.artist_display, compilation = excluded.compilation,
             mb_release_group_id = COALESCE(excluded.mb_release_group_id, albums.mb_release_group_id)",
        params![key, title, artist, display, m.compilation, m.mb_release_group_id],
    )?;
    let id: i64 = tx.query_row("SELECT id FROM albums WHERE key = ?1", [&key], |r| r.get(0))?;
    ctx.albums.insert(key, id);
    Ok(Some(id))
}

fn write_track(tx: &Transaction, ctx: &mut WriteCtx, id: Option<i64>, s: &Scanned, now: i64) -> rusqlite::Result<i64> {
    let m = &s.meta;
    let album = album_id(tx, ctx, m)?;
    let genre = match &m.genre {
        Some(g) => Some(genre_id(tx, ctx, g)?),
        None => None,
    };
    let art_hash = s.art.as_ref().map(|(h, _)| h.clone());
    // Artwork rows exist only for covers we managed to render.
    let art_hash = match art_hash {
        Some(h) => tx.query_row("SELECT hash FROM artwork WHERE hash = ?1", [&h], |r| r.get::<_, String>(0)).optional()?,
        None => None,
    };
    let lyrics = m.lyrics as i64;
    let created = s.stat.created.min(now);
    let path_nfc = nfc(&s.rel);
    let values = params![
        s.rel, s.stat.size, s.stat.mtime_ns, s.stat.inode, s.audio_id, m.title, m.artist_display,
        album, genre, m.track_no, m.track_total, m.disc_no, m.disc_total, m.year, m.original_year,
        m.duration_ms, m.codec, m.lossless, m.sample_rate, m.bit_depth, m.channels, m.bitrate,
        m.composer, m.isrc, m.mb_recording_id, m.mb_release_group_id,
        m.rg_track_gain, m.rg_track_peak, m.rg_album_gain, m.rg_album_peak,
        lyrics, art_hash, now,
    ];
    let id = match id {
        Some(id) => {
            tx.execute(
                "UPDATE tracks SET path=?1, size=?2, mtime_ns=?3, inode=?4, audio_id=?5, title=?6,
                    artist_display=?7, album_id=?8, genre_id=?9, track_no=?10, track_total=?11,
                    disc_no=?12, disc_total=?13, year=?14, original_year=?15, duration_ms=?16,
                    codec=?17, lossless=?18, sample_rate=?19, bit_depth=?20, channels=?21,
                    bitrate=?22, composer=?23, isrc=?24, mb_recording_id=?25,
                    mb_release_group_id=?26, rg_track_gain=?27, rg_track_peak=?28,
                    rg_album_gain=?29, rg_album_peak=?30, lyrics=?31, art_hash=?32,
                    updated_at=?33, missing_since=NULL, path_nfc=?35
                 WHERE id = ?34",
                rusqlite::params_from_iter(
                    values.iter().copied().chain([&id as &dyn rusqlite::ToSql, &path_nfc as &dyn rusqlite::ToSql]),
                ),
            )?;
            id
        }
        None => {
            tx.execute(
                "INSERT INTO tracks(path, size, mtime_ns, inode, audio_id, title, artist_display,
                    album_id, genre_id, track_no, track_total, disc_no, disc_total, year,
                    original_year, duration_ms, codec, lossless, sample_rate, bit_depth, channels,
                    bitrate, composer, isrc, mb_recording_id, mb_release_group_id, rg_track_gain,
                    rg_track_peak, rg_album_gain, rg_album_peak, lyrics, art_hash, updated_at,
                    added_at, path_nfc)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,
                         ?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35)",
                rusqlite::params_from_iter(
                    values.iter().copied().chain([&created as &dyn rusqlite::ToSql, &path_nfc as &dyn rusqlite::ToSql]),
                ),
            )?;
            tx.last_insert_rowid()
        }
    };
    tx.execute("DELETE FROM track_artists WHERE track_id = ?1", [id])?;
    for (pos, c) in m.credits.iter().enumerate() {
        let aid = artist_id(tx, ctx, c)?;
        tx.execute(
            "INSERT INTO track_artists(track_id, position, artist_id, featured) VALUES (?1, ?2, ?3, ?4)",
            params![id, pos as i64, aid, c.featured],
        )?;
    }
    Ok(id)
}

pub(crate) fn cleanup_orphans(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "DELETE FROM albums WHERE id NOT IN (SELECT album_id FROM tracks WHERE album_id IS NOT NULL);
         DELETE FROM genres WHERE id NOT IN (SELECT genre_id FROM tracks WHERE genre_id IS NOT NULL);
         DELETE FROM artist_images WHERE artist_id NOT IN (SELECT artist_id FROM track_artists)
                                     AND artist_id NOT IN (SELECT artist_id FROM albums WHERE artist_id IS NOT NULL);
         DELETE FROM artists WHERE id NOT IN (SELECT artist_id FROM track_artists)
                               AND id NOT IN (SELECT artist_id FROM albums WHERE artist_id IS NOT NULL);
         DELETE FROM artwork WHERE hash NOT IN (SELECT art_hash FROM tracks WHERE art_hash IS NOT NULL)
                               AND hash NOT IN (SELECT hash FROM artist_images WHERE hash IS NOT NULL);",
    )
}
