//! Putting the phone's changes into a library: the computer's, where they are merged, and the
//! phone's own copy, so it shows them at once and again on top of each library it is sent.
//!
//! The number of the last change is saved in the library together with what it did, so each is
//! done once. A playlist on the computer is a file, which can't be saved together with a number:
//! its edits can be done twice without harm instead (see [`Edit`]).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use vinile_library::changes::{self, What as Noted};
use vinile_library::edit::{EditError, EntryRef, file_name_for, move_to, take_out};
use vinile_library::matching::{Maps, Matcher};
use vinile_library::plays::{End, classify};
use vinile_library::{Library, PlaylistEntry};
use vinile_playlists::{Playlist, write_atomic};

use crate::change::{Added, Change, Edit, Head, Item, Name, Refs, Spot, What};
use crate::{Halted, Steps};

/// Moves a playlist file to the trash.
pub type Trash = Box<dyn Fn(&Path) -> anyhow::Result<()> + Send + Sync>;

/// Where playlists are: `.m3u8` files on the computer, only rows on the phone.
pub(crate) trait Lists {
    /// The playlist with this path, if there is one.
    fn at_path(&self, lib: &Library, path: &str) -> anyhow::Result<Option<i64>>;
    /// It is in the database, but is it still there?
    fn is_there(&self, lib: &Library, id: i64) -> anyhow::Result<bool>;
    fn edit(&self, lib: &Library, id: i64, f: &mut dyn FnMut(&mut Playlist, &Path) -> anyhow::Result<()>) -> anyhow::Result<()>;
    /// Make one at `path`. `None`: there is something else there.
    fn create(&self, lib: &Library, path: &str, pl: &Playlist) -> anyhow::Result<Option<i64>>;
    fn rename(&self, lib: &Library, id: i64, title: &str) -> anyhow::Result<()>;
    fn delete(&self, lib: &Library, id: i64) -> anyhow::Result<()>;
}

/// The computer's: the file is what counts, and the library follows it.
pub(crate) struct Files<'a> {
    pub trash: &'a Trash,
}

fn playlist_id(c: &Connection, column: &str, value: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(&format!("SELECT id FROM playlists WHERE {column} = ?1"), [value], |r| r.get(0)).optional()
}

impl Lists for Files<'_> {
    fn at_path(&self, lib: &Library, path: &str) -> anyhow::Result<Option<i64>> {
        let abs = lib.root().join(path);
        // One the library hasn't seen yet, or hasn't seen go.
        lib.apply_paths(&[abs])?;
        Ok(playlist_id(&lib.reader()?, "path", path)?)
    }

    fn is_there(&self, lib: &Library, id: i64) -> anyhow::Result<bool> {
        let abs = lib.playlist_path(id)?;
        let there = abs.is_file();
        if !there {
            lib.apply_paths(&[abs])?;
        }
        Ok(there)
    }

    fn edit(&self, lib: &Library, id: i64, f: &mut dyn FnMut(&mut Playlist, &Path) -> anyhow::Result<()>) -> anyhow::Result<()> {
        lib.edit_file(id, f)
    }

    fn create(&self, lib: &Library, path: &str, pl: &Playlist) -> anyhow::Result<Option<i64>> {
        let abs = lib.root().join(path);
        if abs.symlink_metadata().is_ok() {
            return Ok(None);
        }
        write_atomic(&abs, &pl.to_bytes())?;
        lib.apply_paths(&[abs])?;
        playlist_id(&lib.reader()?, "path", path)?.map(Some).ok_or_else(|| anyhow::anyhow!("{path} was written but isn't in the library (is it left out in Settings?)"))
    }

    fn rename(&self, lib: &Library, id: i64, title: &str) -> anyhow::Result<()> {
        lib.rename_playlist(id, title)
    }

    fn delete(&self, lib: &Library, id: i64) -> anyhow::Result<()> {
        let abs = lib.playlist_path(id)?;
        (self.trash)(&abs)?;
        lib.apply_paths(&[abs])?;
        Ok(())
    }
}

/// The phone's: what the computer's files hold, as rows. No files.
pub(crate) struct Rows;

fn write_rows(tx: &Transaction, lib: &Library, id: i64, pl: &Playlist, dir: &Path) -> anyhow::Result<()> {
    tx.execute("DELETE FROM playlist_entries WHERE playlist_id = ?1", [id])?;
    let mut q = tx.prepare("INSERT INTO playlist_entries(playlist_id, position, location, track_id) VALUES (?1, ?2, ?3, ?4)")?;
    for (i, e) in pl.entries.iter().enumerate() {
        q.execute(params![id, i as i64, e.location, lib.track_at(tx, &e.location, dir)])?;
    }
    Ok(())
}

fn dir_of(lib: &Library, path: &str) -> PathBuf {
    lib.root().join(path).parent().map_or_else(|| lib.root().to_path_buf(), Path::to_path_buf)
}

fn path_of(c: &Connection, id: i64) -> anyhow::Result<String> {
    Ok(c.query_row("SELECT path FROM playlists WHERE id = ?1", [id], |r| r.get(0)).optional()?.ok_or(EditError::Gone)?)
}

impl Lists for Rows {
    fn at_path(&self, lib: &Library, path: &str) -> anyhow::Result<Option<i64>> {
        Ok(playlist_id(&lib.reader()?, "path", path)?)
    }

    fn is_there(&self, _: &Library, _: i64) -> anyhow::Result<bool> {
        Ok(true)
    }

    fn edit(&self, lib: &Library, id: i64, f: &mut dyn FnMut(&mut Playlist, &Path) -> anyhow::Result<()>) -> anyhow::Result<()> {
        let c = lib.reader()?;
        let dir = dir_of(lib, &path_of(&c, id)?);
        let mut pl = Playlist::new(None);
        let mut q = c.prepare("SELECT location FROM playlist_entries WHERE playlist_id = ?1 ORDER BY position")?;
        for location in q.query_map([id], |r| r.get(0))? {
            pl.entries.push(PlaylistEntry { directives: Vec::new(), location: location? });
        }
        let before = pl.clone();
        f(&mut pl, &dir)?;
        if pl != before {
            lib.in_transaction(|tx| write_rows(tx, lib, id, &pl, &dir))?;
        }
        Ok(())
    }

    fn create(&self, lib: &Library, path: &str, pl: &Playlist) -> anyhow::Result<Option<i64>> {
        lib.in_transaction(|tx| {
            if playlist_id(tx, "path", path)?.is_some() {
                return Ok(None);
            }
            tx.execute(
                "INSERT INTO playlists(path, title, mtime_ns, content_hash, uid) VALUES (?1, ?2, 0, '', lower(hex(randomblob(16))))",
                params![path, pl.title().unwrap_or_default()],
            )?;
            let id = tx.last_insert_rowid();
            write_rows(tx, lib, id, pl, &dir_of(lib, path))?;
            Ok(Some(id))
        })
    }

    fn rename(&self, lib: &Library, id: i64, title: &str) -> anyhow::Result<()> {
        let name = file_name_for(title).ok_or(EditError::EmptyName)?;
        lib.in_transaction(|tx| {
            let old = path_of(tx, id)?;
            let new = old.rsplit_once('/').map_or(name.clone(), |(dir, _)| format!("{dir}/{name}"));
            if new != old && playlist_id(tx, "path", &new)?.is_some() {
                return Err(EditError::Exists(title.to_string()).into());
            }
            tx.execute("UPDATE playlists SET path = ?1, title = ?2 WHERE id = ?3", params![new, title.trim(), id])?;
            tx.execute("UPDATE OR REPLACE playlist_covers SET path = ?1 WHERE path = ?2", params![new, old])?;
            Ok(())
        })
    }

    fn delete(&self, lib: &Library, id: i64) -> anyhow::Result<()> {
        lib.in_transaction(|tx| Ok(tx.execute("DELETE FROM playlists WHERE id = ?1", [id]).map(drop)?))
    }
}

/// What an entry is: a track, or for one that isn't in the library its location.
#[derive(Debug, Clone, PartialEq)]
struct Who {
    track: Option<i64>,
    location: String,
}

impl Who {
    fn same(&self, o: &Who) -> bool {
        (self.track.is_some() && self.track == o.track) || (!self.location.is_empty() && self.location == o.location)
    }
}

/// The entries of `pl` that `items` mean, as they are there now, each at most once and nearest to
/// where it was.
struct Here {
    who: Vec<Who>,
    taken: HashSet<usize>,
}

impl Here {
    fn new(lib: &Library, c: &Connection, pl: &Playlist, dir: &Path) -> Here {
        let who = pl.entries.iter().map(|e| Who { track: lib.track_at(c, &e.location, dir), location: e.location.clone() }).collect();
        Here { who, taken: HashSet::new() }
    }

    fn find(&self, w: &Who, near: usize) -> Option<usize> {
        let free = self.who.iter().enumerate().filter(|(i, x)| x.same(w) && !self.taken.contains(i));
        free.min_by_key(|(i, _)| i.abs_diff(near)).map(|(i, _)| i)
    }

    /// How many of it there are, those taken aside.
    fn count(&self, w: &Who) -> usize {
        self.who.iter().enumerate().filter(|(i, x)| x.same(w) && !self.taken.contains(i)).count()
    }

    fn entry(&self, i: usize) -> EntryRef {
        EntryRef { position: i, location: self.who[i].location.clone() }
    }
}

/// When this last changed, by the computer's clock (0: never, or unknown).
pub(crate) fn last_changed(c: &Connection, what: Noted, track: i64, item: &str) -> rusqlite::Result<i64> {
    let noted = changes::last(c, what, track, item)?.unwrap_or(0);
    let kept: Option<i64> = match what {
        Noted::Like => c.query_row("SELECT liked_at FROM likes WHERE track_id = ?1", [track], |r| r.get(0)).optional()?,
        Noted::Resume => c.query_row("SELECT updated_at FROM resume WHERE context = ?1", [item], |r| r.get(0)).optional()?,
        Noted::Mood | Noted::LyricsOffset => None,
    };
    Ok(noted.max(kept.unwrap_or(0)))
}

/// The last change of `device` that this library includes.
pub(crate) fn last_applied(c: &Connection, device: &str) -> rusqlite::Result<i64> {
    Ok(c.query_row("SELECT last_change FROM devices WHERE id = ?1", [device], |r| r.get(0)).optional()?.unwrap_or(0))
}

fn mark(tx: &Transaction, device: &str, n: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO devices(id, last_change) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET last_change = max(last_change, excluded.last_change)",
        params![device, n],
    )?;
    Ok(())
}

/// What its changes call a playlist → (what it is called now, how far it is included already).
fn renamed_to(c: &Connection, device: &str, uid: &str) -> rusqlite::Result<(String, i64)> {
    let row = c.query_row("SELECT now, through FROM device_playlists WHERE device = ?1 AND uid = ?2", [device, uid], |r| Ok((r.get(0)?, r.get(1)?)));
    Ok(row.optional()?.unwrap_or_else(|| (uid.to_string(), 0)))
}

/// The id here of a playlist as its changes call it.
pub(crate) fn playlist_by_uid(c: &Connection, device: &str, uid: &str) -> rusqlite::Result<Option<i64>> {
    playlist_id(c, "uid", &renamed_to(c, device, uid)?.0)
}

/// The path of a playlist to bring back, if it can be used as it is: a playlist inside the music
/// folder, in a folder that exists.
fn safe_path(lib: &Library, path: &str) -> bool {
    let p = Path::new(path);
    let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    matches!(ext.as_deref(), Some("m3u8" | "m3u"))
        && p.components().all(|c| matches!(c, Component::Normal(n) if !n.to_string_lossy().starts_with('.')))
        && dir_of(lib, path).is_dir()
}

/// What a playlist edit leaves to be saved along with its number.
#[derive(Default)]
struct Outcome {
    /// The playlist made for it, which takes its uid; its changes up to this one are in it.
    made: Option<(i64, i64)>,
    /// It is called this here.
    now: Option<String>,
    /// What could not be done yet.
    left: Option<Change>,
}

#[derive(Clone, Copy)]
pub(crate) struct Target<'a> {
    pub lib: &'a Library,
    pub device: &'a str,
    pub lists: &'a dyn Lists,
    /// Now by the computer's clock, and how far ahead of the phone's that is.
    pub now: i64,
    pub offset: i64,
    /// The changes were made in this very library: their ids are its own.
    pub own_ids: bool,
    /// Changes up to this one were included before (the computer was restored since).
    pub again: i64,
    /// The phone's playlists that were edited, as they are there now.
    pub heads: &'a HashMap<String, Head>,
    pub steps: &'a Steps,
    pub problems: &'a RefCell<Vec<String>>,
}

impl Target<'_> {
    /// Put in the changes this library doesn't include yet, in order. Returns the number of the
    /// last one it includes.
    pub fn apply(&self, changes: &[Change]) -> anyhow::Result<i64> {
        let from = last_applied(&self.lib.reader()?, self.device)?;
        let mut rest = &changes[changes.iter().take_while(|c| c.n <= from).count()..];
        let matcher = self.matcher(rest)?;
        while let Some(first) = rest.first() {
            if let What::Playlist { uid, edit } = &first.what {
                self.playlist(first, uid, edit, matcher.as_ref())?;
                rest = &rest[1..];
            } else {
                let many = rest.iter().take_while(|c| !matches!(c.what, What::Playlist { .. })).count();
                let (group, tail) = rest.split_at(many);
                self.lib.in_transaction(|tx| {
                    for c in group {
                        if !self.state(tx, c, matcher.as_ref())? {
                            self.wait(tx, c)?;
                        }
                    }
                    self.steps.reach("changes written")?;
                    Ok(mark(tx, self.device, group[many - 1].n)?)
                })?;
                rest = tail;
            }
            self.steps.reach("changes saved")?;
        }
        Ok(last_applied(&self.lib.reader()?, self.device)?)
    }

    /// Try the changes again whose tracks weren't here.
    pub fn apply_waiting(&self) -> anyhow::Result<()> {
        let c = self.lib.reader()?;
        let mut q = c.prepare("SELECT change FROM device_waiting WHERE device = ?1 ORDER BY n")?;
        let waiting: Vec<String> = q.query_map([self.device], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let waiting: Vec<Change> = waiting.iter().filter_map(|t| serde_json::from_str(t).ok()).collect();
        let matcher = self.matcher(&waiting)?;
        for c in &waiting {
            if let What::Playlist { uid, edit } = &c.what {
                self.playlist(c, uid, edit, matcher.as_ref())?;
            } else {
                self.lib.in_transaction(|tx| {
                    if self.state(tx, c, matcher.as_ref())? {
                        self.done_waiting(tx, c.n)?;
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    fn matcher(&self, changes: &[Change]) -> anyhow::Result<Option<Matcher>> {
        Ok(if self.own_ids || changes.is_empty() { None } else { Some(Matcher::new(&self.lib.reader()?)?) })
    }

    fn wait(&self, tx: &Transaction, c: &Change) -> anyhow::Result<()> {
        tx.execute("INSERT OR REPLACE INTO device_waiting(device, n, change) VALUES (?1, ?2, ?3)", params![self.device, c.n, serde_json::to_string(c)?])?;
        Ok(())
    }

    fn done_waiting(&self, tx: &Transaction, n: i64) -> rusqlite::Result<()> {
        tx.execute("DELETE FROM device_waiting WHERE device = ?1 AND n = ?2", params![self.device, n])?;
        Ok(())
    }

    /// The phone's track ids → this library's.
    fn tracks(&self, refs: &Refs, matcher: Option<&Matcher>) -> HashMap<i64, i64> {
        match matcher {
            Some(m) => m.map(&refs.tracks),
            None if self.own_ids => refs.tracks.iter().map(|t| (t.id, t.id)).collect(),
            None => HashMap::new(),
        }
    }

    /// When a change was made, by the computer's clock.
    fn when(&self, c: &Change) -> i64 {
        (c.at + self.offset).min(self.now).max(c.after + 1)
    }

    /// Everything but playlists. `false`: its track isn't here.
    fn state(&self, tx: &Transaction, c: &Change, matcher: Option<&Matcher>) -> anyhow::Result<bool> {
        let tracks = self.tracks(&c.refs, matcher);
        let mut ids = c.refs.ids.clone();
        for (_, uid) in &mut ids.playlists {
            *uid = renamed_to(tx, self.device, uid)?.0;
        }
        let maps = Maps::new(tx, &tracks, &ids, "uid")?;
        let at = self.when(c);
        // The latest wins: when it changed here since, this one came too late.
        let wins = |what, track, item: &str| -> anyhow::Result<bool> {
            let wins = at > last_changed(tx, what, track, item)?;
            if wins {
                changes::note(tx, what, track, item, at)?;
            }
            Ok(wins)
        };
        match &c.what {
            What::Play { track, started_at, ms, duration, context, end } => {
                let Some(t) = maps.track(*track) else { return Ok(false) };
                let end = End::parse(end).unwrap_or(End::Stopped);
                let o = classify(*ms, *duration, end);
                let context = context.as_deref().and_then(|x| maps.context(x));
                tx.prepare_cached(
                    "INSERT INTO play_events(track_id, started_at, ms_played, duration_ms, context, end_reason, counted, skipped)
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 WHERE NOT EXISTS (SELECT 1 FROM play_events WHERE track_id = ?1 AND started_at = ?2)",
                )?
                .execute(params![t, started_at, ms, duration, context, end.as_str(), o.counted, o.skipped])?;
            }
            What::Like { track, liked, since } => {
                let Some(t) = maps.track(*track) else { return Ok(false) };
                if wins(Noted::Like, t, "")? {
                    if *liked {
                        tx.execute("INSERT OR IGNORE INTO likes(track_id, liked_at) VALUES (?1, ?2)", params![t, since.unwrap_or(at)])?;
                    } else {
                        tx.execute("DELETE FROM likes WHERE track_id = ?1", [t])?;
                    }
                }
            }
            What::Mood { track, mood, excluded } => {
                let Some(t) = maps.track(*track) else { return Ok(false) };
                if wins(Noted::Mood, t, mood)? {
                    let sql = if *excluded {
                        "INSERT OR IGNORE INTO mood_exclusions(track_id, mood) VALUES (?1, ?2)"
                    } else {
                        "DELETE FROM mood_exclusions WHERE track_id = ?1 AND mood = ?2"
                    };
                    tx.execute(sql, params![t, mood])?;
                }
            }
            What::LyricsOffset { track, ms } => {
                let Some(t) = maps.track(*track) else { return Ok(false) };
                if wins(Noted::LyricsOffset, t, "")? {
                    tx.execute("DELETE FROM lyrics_offsets WHERE track_id = ?1", [t])?;
                    if *ms != 0 {
                        tx.execute("INSERT INTO lyrics_offsets(track_id, offset_ms) VALUES (?1, ?2)", params![t, ms])?;
                    }
                }
            }
            What::Resume { context, track, position_ms, finished, shuffled, heard } => {
                let Some(t) = maps.track(*track) else { return Ok(false) };
                // An album or a playlist that is gone has nowhere to go on from.
                let Some(ctx) = maps.context(context) else { return Ok(true) };
                if wins(Noted::Resume, 0, &ctx)? {
                    let heard: Vec<String> = heard.iter().filter_map(|&h| maps.track(h)).map(|h| h.to_string()).collect();
                    tx.execute(
                        "INSERT OR REPLACE INTO resume(context, track_id, position_ms, finished, shuffled, heard, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![ctx, t, position_ms, finished, shuffled, heard.join(","), at],
                    )?;
                }
            }
            What::Forget { context } => {
                if let Some(ctx) = maps.context(context)
                    && wins(Noted::Resume, 0, &ctx)?
                {
                    tx.execute("DELETE FROM resume WHERE context = ?1", [&ctx])?;
                }
            }
            What::Playlist { .. } => anyhow::bail!("a playlist edit among the rest"),
        }
        Ok(true)
    }

    fn playlist(&self, c: &Change, uid: &str, edit: &Edit, matcher: Option<&Matcher>) -> anyhow::Result<()> {
        let done = match self.playlist_edit(c, uid, edit, matcher) {
            Ok(done) => done,
            Err(e) if e.is::<Halted>() => return Err(e),
            // A folder Vinile can't write to, a full disk: the rest goes on, and this is tried
            // again at the next sync.
            Err(e) => {
                tracing::warn!("change {} to a playlist could not be made: {e:#}", c.n);
                self.problems.borrow_mut().push(format!("{e:#}"));
                Outcome { left: Some(c.clone()), ..Default::default() }
            }
        };
        self.steps.reach("playlist written")?;
        self.lib.in_transaction(|tx| {
            let link = |now: &str, through: i64| {
                tx.execute(
                    "INSERT OR REPLACE INTO device_playlists(device, uid, now, through) VALUES (?1, ?2, ?3, ?4)",
                    params![self.device, uid, now, through],
                )
            };
            if let Some((id, through)) = done.made {
                tx.execute("UPDATE playlists SET uid = ?1 WHERE id = ?2", params![uid, id])?;
                link(uid, through)?;
            } else if let Some(now) = &done.now {
                link(now, 0)?;
            }
            match &done.left {
                Some(left) => self.wait(tx, left)?,
                None => self.done_waiting(tx, c.n)?,
            }
            Ok(mark(tx, self.device, c.n)?)
        })
    }

    fn playlist_edit(&self, c: &Change, uid: &str, edit: &Edit, matcher: Option<&Matcher>) -> anyhow::Result<Outcome> {
        let (lib, db) = (self.lib, self.lib.reader()?);
        let (now, through) = renamed_to(&db, self.device, uid)?;
        if c.n <= through {
            return Ok(Outcome::default());
        }
        let again = c.n <= self.again;
        let head = self.heads.get(uid);
        let tracks = self.tracks(&c.refs, matcher);
        let mut done = Outcome::default();
        let mut id = playlist_id(&db, "uid", &now)?;
        if let Some(i) = id
            && !self.lists.is_there(lib, i)?
        {
            id = None;
        }
        // Not here by its id: one with the same name is taken to be it (made on both sides, or a
        // library restored from before it was there), so there are never two.
        if id.is_none() && !matches!(edit, Edit::Delete { .. }) {
            id = self.by_name(edit, head, again)?;
            if let Some(there) = id {
                done.now = Some(lib.reader()?.query_row("SELECT uid FROM playlists WHERE id = ?1", [there], |r| r.get(0))?);
            }
        }
        // Tracks that aren't here wait as an edit of their own.
        let (found, lost): (Vec<Added>, Vec<Added>) = match edit {
            Edit::Create { tracks: t, .. } | Edit::Add { tracks: t, .. } => t.iter().partition(|a| tracks.contains_key(&a.track)),
            _ => Default::default(),
        };
        let found: Vec<Added> = found.iter().map(|a| Added { track: tracks[&a.track], have: a.have }).collect();

        let Some(id) = id else {
            match (edit, head) {
                (Edit::Delete { .. }, _) => {}
                (Edit::Create { title, .. }, _) if !again => {
                    let id = self.create(title, None, |pl, dir| {
                        pl.entries = lib.entries_for(pl, &found.iter().map(|a| a.track).collect::<Vec<_>>(), dir)?;
                        Ok(())
                    })?;
                    done.made = Some((id, c.n));
                    done.left = waiting(c, uid, lost);
                }
                // Deleted here, edited there: it comes back as the phone has it.
                (_, Some(head)) => {
                    let tracks = self.tracks(&head.refs, matcher);
                    let id = self.create(&head.name.title, Some(&head.name.path), |pl, dir| {
                        for e in &head.entries {
                            let known = e.track.and_then(|t| tracks.get(&t));
                            let made = known.map(|&t| lib.entries_for(pl, &[t], dir)).transpose()?.and_then(|mut v| v.pop());
                            pl.entries.push(made.unwrap_or_else(|| PlaylistEntry { directives: Vec::new(), location: e.location.clone() }));
                        }
                        Ok(())
                    })?;
                    done.made = Some((id, head.last.max(c.n)));
                }
                // Gone on both sides.
                _ => {}
            }
            return Ok(done);
        };

        let who = |i: &Item| Who { track: i.track.and_then(|t| tracks.get(&t).copied()), location: i.location.clone() };
        match edit {
            Edit::Create { .. } | Edit::Add { .. } => {
                // Included before: only what the phone still has, and nobody misses twice.
                let kept: Option<HashSet<i64>> = again.then(|| {
                    let map = head.map(|h| self.tracks(&h.refs, matcher)).unwrap_or_default();
                    head.iter().flat_map(|h| &h.entries).filter_map(|e| map.get(&e.track?).copied()).collect()
                });
                let at = if let Edit::Add { at, .. } = edit { at.as_ref() } else { None };
                self.lists.edit(lib, id, &mut |pl, dir| {
                    let mut here = Here::new(lib, &db, pl, dir);
                    let at = spot(&here, at, &who).unwrap_or(pl.entries.len());
                    let mut new = Vec::new();
                    for a in &found {
                        let w = Who { track: Some(a.track), location: String::new() };
                        if here.count(&w) < a.have && kept.as_ref().is_none_or(|k| k.contains(&a.track)) {
                            new.push(a.track);
                            here.who.push(w);
                        }
                    }
                    let new = lib.entries_for(pl, &new, dir)?;
                    pl.entries.splice(at..at, new);
                    Ok(())
                })?;
                done.left = waiting(c, uid, lost);
            }
            _ if again => {}
            Edit::Remove { entries } => self.lists.edit(lib, id, &mut |pl, dir| {
                let mut here = Here::new(lib, &db, pl, dir);
                let mut out = Vec::new();
                for e in entries {
                    let w = who(e);
                    if here.count(&w) > e.left
                        && let Some(i) = here.find(&w, e.position)
                    {
                        out.push(here.entry(i));
                        here.taken.insert(i);
                    }
                }
                take_out(pl, &out);
                Ok(())
            })?,
            Edit::Move { entries, to } => self.lists.edit(lib, id, &mut |pl, dir| {
                let mut here = Here::new(lib, &db, pl, dir);
                let mut moved = Vec::new();
                for e in entries {
                    if let Some(i) = here.find(&who(e), e.position) {
                        moved.push(here.entry(i));
                        here.taken.insert(i);
                    }
                }
                let to = spot(&here, to.as_ref(), &who).unwrap_or(pl.entries.len());
                move_to(pl, &moved, to);
                Ok(())
            })?,
            Edit::Rename { title, .. } => {
                for title in names(title) {
                    match self.lists.rename(lib, id, &title) {
                        Err(e) if matches!(e.downcast_ref(), Some(EditError::Exists(_))) => {}
                        other => return other.map(|()| done),
                    }
                }
            }
            Edit::Delete { title, entries } => {
                // Something else in it than the phone knew of: it was edited here, and stays.
                let mut edited = lib.reader()?.query_row("SELECT title FROM playlists WHERE id = ?1", [id], |r| r.get::<_, String>(0))? != *title;
                self.lists.edit(lib, id, &mut |pl, dir| {
                    let here = Here::new(lib, &db, pl, dir);
                    edited |= here.who.len() != entries.len() || here.who.iter().zip(entries).any(|(w, e)| !w.same(&who(e)));
                    Ok(())
                })?;
                if !edited {
                    self.lists.delete(lib, id)?;
                }
            }
        }
        Ok(done)
    }

    /// A playlist here with a name this one has, or may have here.
    fn by_name(&self, edit: &Edit, head: Option<&Head>, again: bool) -> anyhow::Result<Option<i64>> {
        let made = match edit {
            Edit::Create { title, .. } => file_name_for(title).map(|path| Name { path, title: title.trim().to_string() }),
            _ => None,
        };
        // One made just now can only have its first name; an older one, any it has had.
        let had = head.filter(|_| again || made.is_none()).into_iter().flat_map(|h| h.was.iter().chain([&h.name]));
        let names: Vec<&Name> = had.chain(&made).collect();
        for n in &names {
            if safe_path(self.lib, &n.path)
                && let Some(id) = self.lists.at_path(self.lib, &n.path)?
            {
                return Ok(Some(id));
            }
        }
        // Its file was renamed by another program, which leaves the title.
        let c = self.lib.reader()?;
        for n in &names {
            let mut q = c.prepare("SELECT id, uid FROM playlists WHERE title = ?1")?;
            let all: Vec<(i64, String)> = q.query_map([&n.title], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            if let [(id, uid)] = &all[..]
                && !head.is_some_and(|h| h.others.contains(uid))
                && self.lists.is_there(self.lib, *id)?
            {
                return Ok(Some(*id));
            }
        }
        Ok(None)
    }

    /// Make a playlist, at `path` if that is free, or under the first name that is.
    fn create(&self, title: &str, path: Option<&str>, fill: impl Fn(&mut Playlist, &Path) -> anyhow::Result<()>) -> anyhow::Result<i64> {
        let path = path.filter(|p| safe_path(self.lib, p));
        let free = names(title).filter_map(|t| file_name_for(&t).map(|p| (t, p)));
        for (title, path) in path.map(|p| (title.to_string(), p.to_string())).into_iter().chain(free) {
            let mut pl = Playlist::new(Some(&title));
            fill(&mut pl, &dir_of(self.lib, &path))?;
            if let Some(id) = self.lists.create(self.lib, &path, &pl)? {
                return Ok(id);
            }
        }
        Err(EditError::EmptyName.into())
    }
}

/// A title, and the same with a number for when it is taken.
fn names(title: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(title.to_string()).chain((2..1000).map(move |n| format!("{title} ({n})")))
}

/// An edit for the tracks that aren't here, to try again later.
fn waiting(c: &Change, uid: &str, lost: Vec<Added>) -> Option<Change> {
    (!lost.is_empty()).then(|| Change { what: What::Playlist { uid: uid.to_string(), edit: Edit::Add { tracks: lost, at: None } }, ..c.clone() })
}

/// Where a spot is in the playlist as it is now. `None`: at its end.
fn spot(here: &Here, s: Option<&Spot>, who: &dyn Fn(&Item) -> Who) -> Option<usize> {
    let s = s?;
    let find = |i: &Item| here.find(&who(i), i.position);
    let before = s.before.as_ref().and_then(find);
    let after = s.after.as_ref().and_then(find).map(|i| i + 1);
    before.or(after).or((s.at < here.who.len()).then_some(s.at))
}
