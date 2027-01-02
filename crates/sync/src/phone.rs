//! The phone's side: its own copy of the library, the list of what was done on it, and its part
//! of a sync.
//!
//! ```text
//! phone.db            the changes, which songs are here, which library is in use
//! g7/library.db       the library in use, and the one before (readers may still have it open)
//! cache/art, cache/artist-banners, playlist-covers
//! ```
//!
//! The library is the computer's, whole, and replaced by each sync. It is never scanned here:
//! the songs on the phone are copies, and the computer says what they are. A new one is put in
//! a folder of its own, the changes it doesn't have yet are made in it again, and then
//! `phone.db` says it is the one in use, which happens at once or not at all.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use vinile_library::changes::What as Noted;
use vinile_library::edit::{EditError, EntryRef, file_name_for};
use vinile_library::mixes::ResumePoint;
use vinile_library::plays::PlayEvent;
use vinile_library::{AppPaths, Library, Options, db};

use crate::apply::{Rows, Target, last_applied, last_changed, playlist_by_uid};
use crate::change::{Added, Change, Edit, Head, Item, Name, Spot, What, refs};
use crate::files::{self, Copying, Job, KEEP_FREE, Next, Part, Report, Wanted, Work};
use crate::key::{Identity, Key};
use crate::progress::Came;
use crate::secure::Patience;
use crate::wire::{Kind, Link, Message, PROTOCOL, unexpected};
use crate::{Halt, Halted, Steps, now_ms};

/// Changes in one message.
const BATCH: usize = 200;
/// Connections that copy songs, with the first.
const CONNECTIONS: usize = 3;

/// Tells how many bytes are free in a folder.
pub type FreeSpace = Box<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

pub struct PhoneOptions {
    /// Vinile's own data.
    pub dir: PathBuf,
    /// The phone's music folder (only what Vinile put there is touched).
    pub music: PathBuf,
    /// Now (unix ms).
    pub clock: Box<dyn Fn() -> i64 + Send + Sync>,
    pub free: FreeSpace,
    /// What the computer calls this phone.
    pub name: String,
    pub patience: Patience,
    pub halt: Option<Halt>,
}

impl PhoneOptions {
    pub fn new(dir: &Path, music: &Path) -> Self {
        PhoneOptions { dir: dir.to_path_buf(), music: music.to_path_buf(), clock: Box::new(now_ms), free: Box::new(files::free_space), name: "Phone".into(), patience: Patience::default(), halt: None }
    }
}

/// Where a track's song is.
#[derive(Debug, Clone, PartialEq)]
pub enum Song {
    Here(PathBuf),
    /// It was, and something else deleted it: see [`Phone::copy_again`].
    Missing,
    NotCopied,
}

/// How a sync went, on the phone.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Synced {
    /// Many songs are gone on the computer: it asks there before anything changes here.
    pub held: bool,
    pub files: Report,
}

/// The last sync that went through, as the phone keeps it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    /// Unix ms.
    pub at: i64,
    /// What the computer took from here.
    pub went: Came,
    pub held: bool,
    pub files: Report,
}

/// What a connection was for.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    Synced(Synced),
    /// One more connection of a sync.
    Helped,
    /// The computer doesn't know this phone any more.
    Unpaired,
    /// It only looked whether the phone is there.
    Nothing,
}

pub struct Phone {
    dir: PathBuf,
    music: PathBuf,
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
    free: FreeSpace,
    steps: Steps,
    name: String,
    patience: Patience,
    me: Identity,
    /// Its public key.
    id: String,
    state: Mutex<State>,
    /// One sync at a time.
    syncing: Mutex<()>,
    /// What the sync under way has to copy, for its other connections.
    work: Mutex<Option<Arc<Work>>>,
    /// What the computer took in syncs that broke off since one last went through.
    went: Mutex<Came>,
    /// What those copied. (Kept as it is: a song on another connection can still arrive after the end.)
    broke: Mutex<Vec<Arc<Work>>>,
}

struct State {
    db: Connection,
    lib: Option<Arc<Library>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn get(&self, key: &str) -> rusqlite::Result<Option<String>> {
        get(&self.db, key)
    }

    fn number(&self, key: &str) -> rusqlite::Result<i64> {
        Ok(self.get(key)?.and_then(|v| v.parse().ok()).unwrap_or(0))
    }
}

fn get(db: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    db.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional()
}

fn put(db: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)", [key, value])?;
    Ok(())
}

fn open_db(path: &Path) -> anyhow::Result<Connection> {
    let mut c = Connection::open(path)?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    // What was done here exists nowhere else until the next sync.
    c.pragma_update(None, "synchronous", "FULL")?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    anyhow::ensure!(version <= 1, "this phone's data was made by a newer Vinile");
    if version == 0 {
        let tx = c.transaction()?;
        tx.execute_batch(
            "CREATE TABLE changes (
                 n       INTEGER PRIMARY KEY AUTOINCREMENT,
                 at      INTEGER NOT NULL,
                 after   INTEGER NOT NULL,
                 key     TEXT,               -- only the last with the same key is kept
                 what    TEXT NOT NULL,      -- JSON
                 refs    TEXT NOT NULL       -- JSON
             );
             CREATE INDEX changes_key ON changes(key);
             CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        put(&tx, "secret", &Identity::new()?.secret())?;
        tx.execute_batch(files::TABLE)?;
        tx.execute_batch("PRAGMA user_version = 1")?;
        tx.commit()?;
    }
    Ok(c)
}

/// The changes after number `n`.
fn changes_after(db: &Connection, n: i64) -> anyhow::Result<Vec<Change>> {
    let mut q = db.prepare("SELECT n, at, after, what, refs FROM changes WHERE n > ?1 ORDER BY n")?;
    let rows = q.query_map([n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?;
    rows.map(|row| {
        let (n, at, after, what, refs) = row?;
        Ok(Change { n, at, after, what: serde_json::from_str(&what)?, refs: serde_json::from_str(&refs)? })
    })
    .collect()
}

fn name_of(c: &Connection, playlist: i64) -> rusqlite::Result<Option<Name>> {
    c.query_row("SELECT path, title FROM playlists WHERE id = ?1", [playlist], |r| Ok(Name { path: r.get(0)?, title: r.get(1)? })).optional()
}

fn items(c: &Connection, playlist: i64) -> rusqlite::Result<Vec<Item>> {
    let mut q = c.prepare("SELECT position, location, track_id FROM playlist_entries WHERE playlist_id = ?1 ORDER BY position")?;
    q.query_map([playlist], |r| Ok(Item { position: r.get::<_, i64>(0)? as usize, location: r.get(1)?, track: r.get(2)?, left: 0 }))?.collect()
}

fn same(a: &Item, b: &Item) -> bool {
    (a.track.is_some() && a.track == b.track) || a.location == b.location
}

/// The playlists these changes edit, as they are in `lib`. The computer has had those up to
/// `taken`.
fn heads(lib: &Library, device: &str, changes: &[Change], taken: i64) -> anyhow::Result<Vec<Head>> {
    let mut last: BTreeMap<&str, i64> = BTreeMap::new();
    for c in changes {
        if let What::Playlist { uid, .. } = &c.what {
            last.insert(uid, c.n);
        }
    }
    let c = lib.reader()?;
    let mut was: HashMap<i64, Vec<Name>> = HashMap::new();
    for change in changes.iter().filter(|c| c.n > taken) {
        if let What::Playlist { uid, edit: Edit::Rename { from, .. } } = &change.what
            && let Some(id) = playlist_by_uid(&c, device, uid)?
        {
            was.entry(id).or_default().push(from.clone());
        }
    }
    let mut out = Vec::new();
    for (uid, last) in last {
        let Some(id) = playlist_by_uid(&c, device, uid)? else { continue };
        let name = name_of(&c, id)?.ok_or(EditError::Gone)?;
        let was = was.get(&id).cloned().unwrap_or_default();
        let titles: Vec<&str> = was.iter().chain([&name]).map(|n| n.title.as_str()).collect();
        let mut q = c.prepare_cached("SELECT uid FROM playlists WHERE id != ?1 AND title IN (SELECT value FROM json_each(?2))")?;
        let others = q.query_map(params![id, serde_json::to_string(&titles)?], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let entries = items(&c, id)?;
        let refs = refs(&c, entries.iter().filter_map(|e| e.track), None)?;
        out.push(Head { uid: uid.to_string(), name, was, others, entries, refs, last });
    }
    Ok(out)
}

/// The place before entry `to`, for entries that stay where they are.
fn spot(items: &[Item], to: usize, moving: &HashSet<usize>) -> Option<Spot> {
    let stays = |i: &&Item| !moving.contains(&i.position);
    let before = items.iter().skip(to).find(stays).cloned()?;
    Some(Spot { before: Some(before), after: items.iter().take(to).rev().find(stays).cloned(), at: to })
}

impl Phone {
    pub fn open(o: PhoneOptions) -> anyhow::Result<Phone> {
        fs::create_dir_all(&o.dir)?;
        fs::create_dir_all(&o.music)?;
        let db = open_db(&o.dir.join("phone.db"))?;
        let me = Identity::from_secret(&get(&db, "secret")?.unwrap_or_default())?;
        let phone = Phone {
            dir: o.dir,
            music: o.music,
            clock: o.clock,
            free: o.free,
            steps: Steps(o.halt),
            name: o.name,
            patience: o.patience,
            id: me.key().to_string(),
            me,
            state: Mutex::new(State { db, lib: None }),
            syncing: Mutex::new(()),
            work: Mutex::new(None),
            went: Mutex::default(),
            broke: Mutex::default(),
        };
        {
            let mut s = lock(&phone.state);
            let in_use = s.number("library")?;
            phone.clean(&[in_use]);
            if in_use > 0 {
                let lib = phone.open_library(in_use)?;
                // Kept in the list, but cut off before they got into the library.
                let from = last_applied(&lib.reader()?, &phone.id)?;
                let changes = changes_after(&s.db, from)?;
                phone.put_in(&s, &lib, &changes, true, &HashMap::new())?;
                s.lib = Some(lib);
            }
        }
        Ok(phone)
    }

    /// Who this phone is: its public key.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn identity(&self) -> &Identity {
        &self.me
    }

    /// Bytes there are for songs: free, or taken by those that are here. `None`: can't be told.
    pub(crate) fn room(&self) -> anyhow::Result<Option<u64>> {
        let here: i64 = lock(&self.state).db.query_row("SELECT COALESCE(SUM(size), 0) FROM files WHERE NOT missing", [], |r| r.get(0))?;
        Ok((self.free)(&self.music).map(|free| free.saturating_add(here as u64)))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Bytes free where the songs are.
    pub fn free(&self) -> Option<u64> {
        (self.free)(&self.music)
    }

    /// Songs that are here, and their bytes.
    pub fn stored(&self) -> anyhow::Result<(usize, u64)> {
        let (songs, bytes): (i64, i64) =
            lock(&self.state).db.query_row("SELECT COUNT(*), COALESCE(SUM(size), 0) FROM files WHERE NOT missing", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((songs as usize, bytes as u64))
    }

    /// Of the sync under way, once it copies something.
    pub fn copying(&self) -> Option<Copying> {
        lock(&self.work).as_ref().map(|w| w.copying())
    }

    /// The last sync that went through, since they were paired.
    pub fn last(&self) -> anyhow::Result<Option<Last>> {
        Ok(lock(&self.state).get("last")?.and_then(|l| serde_json::from_str(&l).ok()))
    }

    /// The computer it follows, and its name.
    pub fn computer(&self) -> anyhow::Result<Option<(Key, String)>> {
        let s = lock(&self.state);
        let Some(key) = s.get("computer")? else { return Ok(None) };
        Ok(Some((key.parse()?, s.get("computer_name")?.unwrap_or_default())))
    }

    /// Follow this computer, and no other, from now on.
    pub fn follow(&self, computer: &Key, name: &str) -> anyhow::Result<()> {
        let mut s = lock(&self.state);
        let tx = s.db.transaction()?;
        put(&tx, "computer", &computer.to_string())?;
        put(&tx, "computer_name", name)?;
        // (Nothing went through with this one yet.)
        tx.execute("DELETE FROM meta WHERE key = 'last'", [])?;
        Ok(tx.commit()?)
    }

    /// Follow none. The library and the songs stay, and so does what the computer hasn't had.
    pub fn unpair(&self) -> anyhow::Result<()> {
        lock(&self.state).db.execute("DELETE FROM meta WHERE key IN ('computer', 'computer_name')", [])?;
        Ok(())
    }

    /// The library in use. `None` before the first sync. Each sync puts another in its place.
    pub fn library(&self) -> Option<Arc<Library>> {
        lock(&self.state).lib.clone()
    }

    /// The image of a custom playlist cover.
    pub fn playlist_cover(&self, file: &str) -> PathBuf {
        self.covers().join(file)
    }

    fn covers(&self) -> PathBuf {
        self.dir.join("playlist-covers")
    }

    fn generation(&self, n: i64) -> PathBuf {
        self.dir.join(format!("g{n}"))
    }

    fn open_library(&self, n: i64) -> anyhow::Result<Arc<Library>> {
        let paths = AppPaths { data: self.generation(n), cache: self.dir.join("cache"), config: self.dir.join("config") };
        Ok(Library::open(&self.music, paths, Options { auto_repair_playlists: false, ignore: Vec::new() })?.0)
    }

    /// Remove libraries but these, and what a sync that was cut off left.
    fn clean(&self, keep: &[i64]) {
        let keep: Vec<PathBuf> = keep.iter().map(|n| self.generation(*n)).collect();
        for e in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.strip_prefix('g').is_some_and(|n| n.parse::<i64>().is_ok()) && !keep.contains(&e.path()) {
                let _ = fs::remove_dir_all(e.path());
            } else if name == "incoming.db" {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    /// Make changes in a library here. `own_ids`: they were made in it.
    fn put_in(&self, s: &State, lib: &Library, changes: &[Change], own_ids: bool, heads: &HashMap<String, Head>) -> anyhow::Result<()> {
        let offset = s.number("offset")?;
        let problems = RefCell::new(Vec::new());
        let t = Target {
            lib,
            device: &self.id,
            lists: &Rows,
            now: (self.clock)() + offset,
            offset,
            own_ids,
            again: 0,
            heads,
            steps: &self.steps,
            problems: &problems,
        };
        t.apply(changes)?;
        Ok(())
    }

    /// Note a change and make it here. `make` looks at the library and says what changes, with
    /// when that had last changed; `None`: nothing does. It also gets how far the computer's
    /// clock is ahead.
    fn change(&self, make: impl FnOnce(&Connection, i64) -> anyhow::Result<Option<(What, i64)>>) -> anyhow::Result<bool> {
        let mut s = lock(&self.state);
        let lib = s.lib.clone().ok_or_else(|| anyhow::anyhow!("nothing has been copied from the computer yet"))?;
        let c = lib.reader()?;
        let (at, offset) = ((self.clock)(), s.number("offset")?);
        let Some((what, after)) = make(&c, offset)? else { return Ok(false) };
        let refs = what.refs(&c)?;
        let tx = s.db.transaction()?;
        let key = what.key(&refs);
        tx.execute("DELETE FROM changes WHERE key = ?1", [&key])?;
        tx.execute(
            "INSERT INTO changes(at, after, key, what, refs) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![at, after, key, serde_json::to_string(&what)?, serde_json::to_string(&refs)?],
        )?;
        let n = tx.last_insert_rowid();
        tx.commit()?;
        self.steps.reach("change kept")?;
        self.put_in(&s, &lib, &[Change { n, at, after, what, refs }], true, &HashMap::new())?;
        Ok(true)
    }

    pub fn record_play(&self, e: &PlayEvent) -> anyhow::Result<()> {
        self.change(|_, offset| {
            // Its time is the phone's; what is kept is the computer's.
            let started_at = e.started_at_ms + offset;
            let (context, end) = (e.context.clone(), e.end.as_str().to_string());
            Ok(Some((What::Play { track: e.track_id, started_at, ms: e.ms_played, duration: e.duration_ms, context, end }, 0)))
        })?;
        Ok(())
    }

    pub fn set_like(&self, track: i64, liked: bool) -> anyhow::Result<()> {
        self.like(track, liked, None)
    }

    /// Undo an unlike: the like comes back with the time it was first given.
    pub fn restore_likes(&self, likes: &[(i64, i64)]) -> anyhow::Result<()> {
        likes.iter().try_for_each(|&(track, since)| self.like(track, true, Some(since)))
    }

    fn like(&self, track: i64, liked: bool, since: Option<i64>) -> anyhow::Result<()> {
        self.change(|c, _| {
            let is: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM likes WHERE track_id = ?1)", [track], |r| r.get(0))?;
            Ok(if is == liked { None } else { Some((What::Like { track, liked, since }, last_changed(c, Noted::Like, track, "")?)) })
        })?;
        Ok(())
    }

    /// "Not this mood", or that it is after all.
    pub fn set_mood_exclusion(&self, track: i64, mood: &str, excluded: bool) -> anyhow::Result<()> {
        self.change(|c, _| {
            let is: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM mood_exclusions WHERE track_id = ?1 AND mood = ?2)", params![track, mood], |r| r.get(0))?;
            let what = What::Mood { track, mood: mood.to_string(), excluded };
            Ok(if is == excluded { None } else { Some((what, last_changed(c, Noted::Mood, track, mood)?)) })
        })?;
        Ok(())
    }

    pub fn set_lyrics_offset(&self, track: i64, ms: i64) -> anyhow::Result<()> {
        self.change(|c, _| {
            Ok(if Library::lyrics_offset(c, track)? == ms { None } else { Some((What::LyricsOffset { track, ms }, last_changed(c, Noted::LyricsOffset, track, "")?)) })
        })?;
        Ok(())
    }

    /// Where an album, a playlist… was left. Its time is now, whatever `p` says.
    pub fn save_resume_point(&self, p: &ResumePoint) -> anyhow::Result<()> {
        self.change(|c, _| {
            let what = What::Resume {
                context: p.context.clone(),
                track: p.track_id,
                position_ms: p.position_ms,
                finished: p.finished,
                shuffled: p.shuffled,
                heard: p.heard.clone(),
            };
            Ok(Some((what, last_changed(c, Noted::Resume, 0, &p.context)?)))
        })?;
        Ok(())
    }

    pub fn forget_resume_point(&self, context: &str) -> anyhow::Result<()> {
        self.change(|c, _| {
            let is = Library::resume_point(c, context)?.is_some();
            Ok(if is { Some((What::Forget { context: context.to_string() }, last_changed(c, Noted::Resume, 0, context)?)) } else { None })
        })?;
        Ok(())
    }

    /// Edit playlist `id`. `make` gets its entries and title; `None`: nothing changes.
    fn edit(&self, id: i64, make: impl FnOnce(&Connection, Vec<Item>, String) -> anyhow::Result<Option<Edit>>) -> anyhow::Result<bool> {
        self.change(|c, _| {
            let row = c.query_row("SELECT uid, title FROM playlists WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let (uid, title) = row.ok_or(EditError::Gone)?;
            Ok(make(c, items(c, id)?, title)?.map(|edit| (What::Playlist { uid, edit }, 0)))
        })
    }

    pub fn create_playlist(&self, title: &str, tracks: &[i64]) -> anyhow::Result<i64> {
        let title = title.trim();
        let path = file_name_for(title).ok_or(EditError::EmptyName)?;
        self.change(|c, _| {
            not_taken(c, &path, title, 0)?;
            let uid = c.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
            Ok(Some((What::Playlist { uid, edit: Edit::Create { title: title.to_string(), tracks: added(&[], tracks) } }, 0)))
        })?;
        let lib = self.library().ok_or(EditError::Gone)?;
        Ok(lib.reader()?.query_row("SELECT id FROM playlists WHERE path = ?1", [&path], |r| r.get(0))?)
    }

    /// Add tracks before entry `at`, or at the end.
    pub fn add_to_playlist(&self, id: i64, tracks: &[i64], at: Option<usize>) -> anyhow::Result<()> {
        self.edit(id, |_, items, _| {
            let at = at.and_then(|at| spot(&items, at, &HashSet::new()));
            Ok((!tracks.is_empty()).then(|| Edit::Add { tracks: added(&items, tracks), at }))
        })?;
        Ok(())
    }

    pub fn remove_from_playlist(&self, id: i64, entries: &[EntryRef]) -> anyhow::Result<()> {
        self.edit(id, |_, items, _| {
            let out = chosen(&items, entries);
            let stay: Vec<&Item> = items.iter().filter(|i| !out.contains(&i.position)).collect();
            let gone = items.iter().filter(|i| out.contains(&i.position));
            let entries: Vec<Item> = gone.map(|i| Item { left: stay.iter().filter(|s| same(s, i)).count(), ..i.clone() }).collect();
            Ok((!entries.is_empty()).then_some(Edit::Remove { entries }))
        })?;
        Ok(())
    }

    /// Move entries so they sit before the one at `to` (the number of entries: the end).
    pub fn move_in_playlist(&self, id: i64, entries: &[EntryRef], to: usize) -> anyhow::Result<()> {
        self.edit(id, |_, items, _| {
            let moving = chosen(&items, entries);
            let to = spot(&items, to, &moving);
            let entries: Vec<Item> = items.into_iter().filter(|i| moving.contains(&i.position)).collect();
            Ok((!entries.is_empty()).then_some(Edit::Move { entries, to }))
        })?;
        Ok(())
    }

    pub fn rename_playlist(&self, id: i64, title: &str) -> anyhow::Result<()> {
        let title = title.trim();
        let name = file_name_for(title).ok_or(EditError::EmptyName)?;
        self.edit(id, |c, _, old| {
            let from = name_of(c, id)?.ok_or(EditError::Gone)?;
            let to = from.path.rsplit_once('/').map_or(name.clone(), |(dir, _)| format!("{dir}/{name}"));
            not_taken(c, &to, title, id)?;
            Ok((old != title).then(|| Edit::Rename { title: title.to_string(), from }))
        })?;
        Ok(())
    }

    pub fn delete_playlist(&self, id: i64) -> anyhow::Result<()> {
        self.edit(id, |_, entries, title| Ok(Some(Edit::Delete { title, entries })))?;
        Ok(())
    }

    /// Where the song of this track is on the phone.
    pub fn song(&self, track: i64) -> anyhow::Result<Song> {
        let s = lock(&self.state);
        let Some(lib) = &s.lib else { return Ok(Song::NotCopied) };
        let path: Option<String> = lib.reader()?.query_row("SELECT path FROM tracks WHERE id = ?1", [track], |r| r.get(0)).optional()?;
        let row: Option<(String, bool)> = match path {
            Some(p) => s.db.query_row("SELECT local, missing FROM files WHERE path = ?1", [p], |r| Ok((r.get(0)?, r.get(1)?))).optional()?,
            None => None,
        };
        Ok(match row {
            None => Song::NotCopied,
            Some((local, false)) if self.music.join(&local).is_file() => Song::Here(self.music.join(local)),
            Some(_) => Song::Missing,
        })
    }

    /// The tracks whose song was copied: `false` if something else deleted it since, as far as is
    /// known ([`Phone::song`] looks, and each sync).
    pub fn copied(&self) -> anyhow::Result<HashMap<i64, bool>> {
        let s = lock(&self.state);
        let Some(lib) = &s.lib else { return Ok(HashMap::new()) };
        let files: HashMap<String, bool> =
            s.db.prepare("SELECT path, NOT missing FROM files")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let c = lib.reader()?;
        let mut q = c.prepare("SELECT id, path FROM tracks WHERE missing_since IS NULL")?;
        let all = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashMap::with_capacity(files.len());
        for t in all {
            let (id, path) = t?;
            out.extend(files.get(&path).map(|&here| (id, here)));
        }
        Ok(out)
    }

    /// Songs that something else on the phone deleted, as far as is known: each sync looks.
    pub fn missing(&self) -> anyhow::Result<Vec<i64>> {
        let s = lock(&self.state);
        let Some(lib) = &s.lib else { return Ok(Vec::new()) };
        let c = lib.reader()?;
        let mut find = c.prepare("SELECT id FROM tracks WHERE path = ?1 AND missing_since IS NULL")?;
        let paths: Vec<String> = s.db.prepare("SELECT path FROM files WHERE missing ORDER BY path")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for p in paths {
            out.extend(find.query_row([p], |r| r.get::<_, i64>(0)).optional()?);
        }
        Ok(out)
    }

    /// Copy these again at the next sync, though something on the phone deleted them.
    pub fn copy_again(&self, tracks: &[i64]) -> anyhow::Result<()> {
        for &t in tracks {
            if self.song(t)? == Song::Missing {
                let s = lock(&self.state);
                let Some(lib) = &s.lib else { continue };
                let path: String = lib.reader()?.query_row("SELECT path FROM tracks WHERE id = ?1", [t], |r| r.get(0))?;
                s.db.execute("DELETE FROM files WHERE path = ?1", [path])?;
            }
        }
        Ok(())
    }

    /// Talk to the computer that connected.
    pub fn handle(&self, stream: impl Read + Write) -> anyhow::Result<Heard> {
        self.handle_with(stream, &|| {})
    }

    /// `syncs` is called when it turns out to be a sync.
    pub(crate) fn handle_with(&self, stream: impl Read + Write, syncs: &dyn Fn()) -> anyhow::Result<Heard> {
        let mut link = Link::new(stream);
        let result = self.talk(&mut link, syncs);
        if let Err(e) = &result
            && !e.is::<Halted>()
        {
            // Whether or not it still hears it.
            let _ = link.send(&Message::Problem(format!("{e:#}")));
        }
        result
    }

    fn talk<S: Read + Write>(&self, link: &mut Link<S>, syncs: &dyn Fn()) -> anyhow::Result<Heard> {
        let first = match link.recv() {
            Err(e) if e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof) => return Ok(Heard::Nothing),
            m => m?,
        };
        let kind = match first {
            Message::Unpair => {
                self.unpair()?;
                link.send(&Message::Bye)?;
                return Ok(Heard::Unpaired);
            }
            Message::Hello { protocol, computer, device, kind } => {
                anyhow::ensure!(protocol == PROTOCOL, "the phone and the computer have different versions of Vinile: update the older one");
                anyhow::ensure!(device == self.id, "this phone isn't the one that was paired");
                let known = lock(&self.state).get("computer")?;
                let known = known.ok_or_else(|| anyhow::anyhow!("this phone isn't paired with a computer"))?;
                anyhow::ensure!(known == computer, "this phone is paired with another computer");
                kind
            }
            m => return Err(unexpected(&m)),
        };
        if kind == Kind::Files {
            let work = lock(&self.work).clone();
            if let Some(w) = work {
                self.copy(link, &w, None)?;
            }
            link.send(&Message::Done(Report::default()))?;
            return Ok(Heard::Helped);
        }
        let _one = match self.syncing.try_lock() {
            Ok(l) => l,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => anyhow::bail!("the phone is in the middle of another sync"),
        };
        syncs();
        let done = self.sync(link)?;
        let mut last = Last { at: (self.clock)(), went: std::mem::take(&mut *lock(&self.went)), held: done.held, files: done.files.clone() };
        for r in std::mem::take(&mut *lock(&self.broke)).iter().map(|w| w.report()) {
            last.files.copied += r.copied;
            last.files.bytes += r.bytes;
        }
        put(&lock(&self.state).db, "last", &serde_json::to_string(&last)?)?;
        Ok(Heard::Synced(done))
    }

    fn sync<S: Read + Write>(&self, link: &mut Link<S>) -> anyhow::Result<Synced> {
        let library = lock(&self.state).get("hash")?.unwrap_or_default();
        link.send(&Message::Welcome { protocol: PROTOCOL, device: self.id.clone(), now: (self.clock)(), database: db::VERSION, library, room: self.room()? })?;
        let Message::Since { n: from, offset } = link.recv()? else { anyhow::bail!("the computer didn't say what it has") };

        // What it hasn't had.
        let (heads, changes, again) = {
            let s = lock(&self.state);
            put(&s.db, "offset", &offset.to_string())?;
            let last: i64 = s.db.query_row("SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'changes'), 0)", [], |r| r.get(0))?;
            anyhow::ensure!(from <= last, "the computer knows of changes this phone has lost: pair them again");
            let again = s.number("taken")?;
            self.taken(&s, from)?;
            let changes = changes_after(&s.db, from)?;
            let heads = s.lib.as_ref().map_or(Ok(Vec::new()), |lib| heads(lib, &self.id, &changes, again))?;
            (heads, changes, again)
        };
        for h in heads {
            link.send(&Message::Playlist(h))?;
        }
        let mut batches: Vec<Vec<Change>> = changes.chunks(BATCH).map(<[Change]>::to_vec).collect();
        if batches.is_empty() {
            batches.push(Vec::new());
        }
        let count = batches.len();
        for (i, list) in batches.into_iter().enumerate() {
            let went: Came = list.iter().collect();
            link.send(&Message::Changes { list, again, more: i + 1 < count })?;
            let Message::Took { n } = link.recv()? else { anyhow::bail!("the computer didn't say what it took") };
            lock(&self.went).add(&went);
            self.taken(&lock(&self.state), n)?;
        }

        // Its library, with those in it.
        match link.recv()? {
            Message::Held => return Ok(Synced { held: true, ..Default::default() }),
            Message::Library { size, hash, same, chosen } => {
                if same {
                    put(&lock(&self.state).db, "chosen", &serde_json::to_string(&chosen)?)?;
                } else {
                    let incoming = self.dir.join("incoming.db");
                    let mut f = fs::File::create(&incoming)?;
                    anyhow::ensure!(link.recv_data(&mut f, size)??, "the library didn't arrive whole");
                    f.sync_all()?;
                    self.steps.reach("library received")?;
                    self.install(&incoming, &hash, &chosen)?;
                }
            }
            m => return Err(unexpected(&m)),
        }
        link.send(&Message::Ready)?;

        let report = self.copy_all(link)?;
        link.send(&Message::Done(report.clone()))?;
        match link.recv()? {
            Message::Bye => Ok(Synced { held: false, files: report }),
            m => Err(unexpected(&m)),
        }
    }

    /// The computer includes changes up to `n`.
    fn taken(&self, s: &State, n: i64) -> anyhow::Result<()> {
        if n > s.number("taken")? {
            put(&s.db, "taken", &n.to_string())?;
        }
        Ok(())
    }

    /// Put a library that arrived in use, with what was done here since it was made.
    fn install(&self, incoming: &Path, hash: &str, chosen: &[i64]) -> anyhow::Result<()> {
        // Nothing is changed here meanwhile: it would go into the library that is about to go.
        let mut s = lock(&self.state);
        let old = s.number("library")?;
        let new = old + 1;
        let dir = self.generation(new);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        fs::rename(incoming, dir.join("library.db"))?;
        let lib = self.open_library(new)?;
        let changes = changes_after(&s.db, last_applied(&lib.reader()?, &self.id)?)?;
        let taken = s.number("taken")?;
        let heads: Vec<Head> = s.lib.as_ref().map_or(Ok(Vec::new()), |l| heads(l, &self.id, &changes, taken))?;
        self.put_in(&s, &lib, &changes, false, &heads.into_iter().map(|h| (h.uid.clone(), h)).collect())?;
        self.steps.reach("library ready")?;
        let tx = s.db.transaction()?;
        put(&tx, "library", &new.to_string())?;
        put(&tx, "hash", hash)?;
        put(&tx, "chosen", &serde_json::to_string(chosen)?)?;
        tx.commit()?;
        s.lib = Some(lib);
        self.clean(&[old, new]);
        self.steps.reach("library in use")
    }

    /// Bring the songs and pictures in line with the library: new ones first, then those that
    /// aren't wanted any more go.
    fn copy_all<S: Read + Write>(&self, link: &mut Link<S>) -> anyhow::Result<Report> {
        let mut report = Report::default();
        let (mut jobs, remove, songs, bytes, start) = {
            let s = lock(&self.state);
            let Some(lib) = &s.lib else { anyhow::bail!("no library to copy songs for") };
            let chosen: Vec<i64> = s.get("chosen")?.map_or(Ok(Vec::new()), |c| serde_json::from_str(&c))?;
            let c = lib.reader()?;
            let mut q = c.prepare("SELECT path, size, mtime_ns, audio_id FROM tracks WHERE id = ?1 AND missing_since IS NULL")?;
            let mut wanted = Vec::new();
            for id in chosen {
                let row = |r: &rusqlite::Row| Ok(Wanted { path: r.get(0)?, size: r.get(1)?, mtime_ns: r.get(2)?, audio_id: r.get(3)?, local: String::new() });
                wanted.extend(q.query_row([id], row).optional()?);
            }
            let mut plan = files::plan(&s.db, &self.music, wanted)?;
            (report.renamed, report.missing) = (plan.renamed, plan.missing);
            let pictures = files::lacking(lib, &self.covers())?;
            let free = (self.free)(&self.music).unwrap_or(u64::MAX);
            let need = if plan.need == 0 { 0 } else { plan.need + KEEP_FREE };
            if need > free {
                if need > free.saturating_add(plan.freed) {
                    report.no_space = Some((need, free));
                    (plan.songs, plan.remove) = (Vec::new(), Vec::new());
                } else {
                    // It fits once what isn't wanted any more is gone.
                    files::remove(&s.db, &self.music, &std::mem::take(&mut plan.remove), &mut report)?;
                }
            }
            // The pictures first: they are small, and the lists show them.
            let (songs, bytes) = (plan.songs.len(), plan.songs.iter().map(|w| w.size as u64).sum::<u64>());
            let jobs: Vec<Job> = pictures.into_iter().chain(plan.songs.into_iter().map(Job::Song)).collect();
            let start = Copying { songs: plan.kept.0, of_songs: plan.kept.0 + songs, bytes: plan.kept.1, of_bytes: plan.kept.1 + bytes, new: songs };
            (jobs, plan.remove, songs, bytes, start)
        };
        if !jobs.is_empty() {
            let many = jobs.len().min(CONNECTIONS) - 1;
            let work = Arc::new(Work::new(std::mem::take(&mut jobs), report, start));
            *lock(&self.work) = Some(work.clone());
            let copied = (|| {
                link.send(&Message::Copying { songs, bytes })?;
                if many > 0 {
                    link.send(&Message::Connections(many))?;
                }
                self.copy(link, &work, Some(self.patience.silence / 4))
            })();
            *lock(&self.work) = None;
            if copied.is_err() {
                work.stop();
                lock(&self.broke).push(work.clone());
            }
            copied?;
            report = work.report();
        }
        // With a new version still to come, the old one stays until then.
        if report.later == 0 {
            files::remove(&lock(&self.state).db, &self.music, &remove, &mut report)?;
        }
        self.steps.reach("files done")?;
        Ok(report)
    }

    /// Copy what there is to copy over this connection. `wait`: and stay until the others are
    /// done too, saying so this often.
    fn copy<S: Read + Write>(&self, link: &mut Link<S>, work: &Work, wait: Option<Duration>) -> anyhow::Result<()> {
        loop {
            let job = match work.take(wait) {
                Next::Copy(job) => job,
                Next::Wait => {
                    link.send(&Message::Still)?;
                    continue;
                }
                Next::Nothing => return Ok(()),
            };
            let did = match &job {
                Job::Song(w) => self.copy_song(link, w).map(|r| match r {
                    Ok(true) => work.done(|d| {
                        d.copied += 1;
                        d.bytes += w.size as u64;
                    }),
                    Ok(false) => work.done(|d| d.later += 1),
                    Err(e) => {
                        if e.kind() == io::ErrorKind::StorageFull {
                            work.stop();
                        }
                        work.done(|d| d.failed.push((w.path.clone(), e.to_string())));
                    }
                }),
                Job::Pictures(names) => self.copy_pictures(link, names).map(|n| work.done(|d| d.pictures += n)),
            };
            if let Err(e) = did {
                work.give_back(job);
                return Err(e);
            }
        }
    }

    /// `false`: the computer doesn't have it as the library says (any more). The inner error is
    /// the phone's own (no space, a name it refuses): the connection is still good.
    fn copy_song<S: Read + Write>(&self, link: &mut Link<S>, w: &Wanted) -> anyhow::Result<io::Result<bool>> {
        link.send(&Message::File { path: w.path.clone(), size: w.size, mtime_ns: w.mtime_ns })?;
        let size = match link.recv()? {
            Message::Data { size } => size,
            Message::No => return Ok(Ok(false)),
            m => return Err(unexpected(&m)),
        };
        let mut part = match Part::new(&self.music, w) {
            Ok(p) => p,
            Err(e) => {
                link.recv_data(&mut io::sink(), size)?.ok();
                return Ok(Err(e));
            }
        };
        match link.recv_data(part.file(), size)? {
            Ok(true) => {}
            other => return Ok(other),
        }
        self.steps.reach("song received")?;
        if let Err(e) = part.finish() {
            return Ok(Err(e));
        }
        self.steps.reach("song in place")?;
        files::save(&lock(&self.state).db, w)?;
        Ok(Ok(true))
    }

    fn copy_pictures<S: Read + Write>(&self, link: &mut Link<S>, names: &[String]) -> anyhow::Result<usize> {
        link.send(&Message::Pictures(names.to_vec()))?;
        let cache = self.dir.join("cache");
        let mut got = 0;
        for name in names {
            let size = match link.recv()? {
                Message::Data { size } => size,
                Message::No => continue,
                m => return Err(unexpected(&m)),
            };
            let mut bytes = Vec::new();
            let whole = link.recv_data(&mut bytes, size)?;
            let (kind, file) = name.split_once('/').unwrap_or_default();
            let dir = match kind {
                "art" => cache.join("art"),
                "banner" => cache.join("artist-banners"),
                _ => self.covers(),
            };
            fs::create_dir_all(&dir)?;
            if matches!(whole, Ok(true)) && vinile_playlists::write_atomic(&dir.join(file), &bytes).is_ok() {
                got += 1;
            }
        }
        Ok(got)
    }
}

/// Another playlist has this name.
fn not_taken(c: &Connection, path: &str, title: &str, except: i64) -> anyhow::Result<()> {
    let taken: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM playlists WHERE path = ?1 AND id != ?2)", params![path, except], |r| r.get(0))?;
    if taken { Err(EditError::Exists(title.to_string()).into()) } else { Ok(()) }
}

/// Tracks to add to a playlist with these entries, and how often it has each afterwards.
fn added(items: &[Item], tracks: &[i64]) -> Vec<Added> {
    let times = |t: i64| items.iter().filter(|i| i.track == Some(t)).count() + tracks.iter().filter(|x| **x == t).count();
    tracks.iter().map(|&t| Added { track: t, have: times(t) }).collect()
}

/// The positions of the entries meant.
fn chosen(items: &[Item], entries: &[EntryRef]) -> HashSet<usize> {
    let mut out = HashSet::new();
    for e in entries {
        let free = items.iter().filter(|i| i.location == e.location && !out.contains(&i.position));
        if let Some(p) = free.map(|i| i.position).min_by_key(|p| p.abs_diff(e.position)) {
            out.insert(p);
        }
    }
    out
}
