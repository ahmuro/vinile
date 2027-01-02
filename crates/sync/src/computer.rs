//! The computer's side: it takes in what the phone did, sends the library, and then hands out
//! the songs and pictures the phone asks for.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use vinile_library::{Library, db};
use xxhash_rust::xxh3::{Xxh3, xxh3_64};

use crate::apply::{Files, Target, Trash, last_applied};
use crate::files::{Report, picture};
use crate::key::{Identity, Key};
use crate::progress::{Came, Progress, Stage, Stopped};
use crate::secure::{NotPaired, Patience, ToPhone, Unreachable, connect_with, refused};
use crate::wire::{Kind, Link, Message, PROTOCOL, unexpected};
use crate::{Halt, Halted, Steps, now_ms};

/// With more songs gone than this since the last sync, the user is asked before the phone
/// follows: a folder that isn't mounted looks the same as one that was emptied.
pub const MANY_GONE: usize = 20;

/// What to copy to a phone. By names, not ids: those may mean something else later.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Selection {
    pub everything: bool,
    pub liked: bool,
    /// Album keys.
    pub albums: Vec<String>,
    /// Normalised names.
    pub artists: Vec<String>,
    /// Their permanent ids.
    pub playlists: Vec<String>,
}

impl Selection {
    /// The tracks it means in this library, those with a file.
    pub fn tracks(&self, c: &Connection) -> anyhow::Result<Vec<i64>> {
        let json = |v: &[String]| serde_json::to_string(v);
        let mut q = c.prepare(
            "SELECT t.id FROM tracks t WHERE t.missing_since IS NULL AND (?1
                 OR (?2 AND t.id IN (SELECT track_id FROM likes))
                 OR t.album_id IN (SELECT id FROM albums WHERE key IN (SELECT value FROM json_each(?3)))
                 OR t.id IN (SELECT track_id FROM track_artists JOIN artists a ON a.id = artist_id WHERE a.norm IN (SELECT value FROM json_each(?4)))
                 OR t.album_id IN (SELECT b.id FROM albums b JOIN artists a ON a.id = b.artist_id WHERE a.norm IN (SELECT value FROM json_each(?4)))
                 OR t.id IN (SELECT e.track_id FROM playlist_entries e JOIN playlists p ON p.id = e.playlist_id WHERE p.uid IN (SELECT value FROM json_each(?5))))
             ORDER BY t.id",
        )?;
        let given = params![self.everything, self.liked, json(&self.albums)?, json(&self.artists)?, json(&self.playlists)?];
        Ok(q.query_map(given, |r| r.get(0))?.collect::<Result<_, _>>()?)
    }

    /// How many songs, and how many bytes they take.
    pub fn size(&self, c: &Connection) -> anyhow::Result<(usize, u64)> {
        let tracks = self.tracks(c)?;
        let sum = "SELECT COALESCE(SUM(size), 0) FROM tracks WHERE id IN (SELECT value FROM json_each(?1))";
        let bytes: i64 = c.query_row(sum, [serde_json::to_string(&tracks)?], |r| r.get(0))?;
        Ok((tracks.len(), bytes as u64))
    }
}

/// Something to pick for a [`Selection`].
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// What the selection calls it.
    pub key: String,
    pub name: String,
    /// The artist of an album.
    pub by: String,
    pub songs: usize,
    pub bytes: u64,
}

fn choices(c: &Connection, sql: &str) -> anyhow::Result<Vec<Choice>> {
    let row = |r: &rusqlite::Row| Ok(Choice { key: r.get(0)?, name: r.get(1)?, by: r.get(2)?, songs: r.get::<_, i64>(3)? as usize, bytes: r.get::<_, i64>(4)? as u64 });
    Ok(c.prepare(sql)?.query_map([], row)?.collect::<Result<_, _>>()?)
}

/// The playlists, by name. (Empty ones too: songs may come.)
pub fn playlists(c: &Connection) -> anyhow::Result<Vec<Choice>> {
    choices(
        c,
        "SELECT p.uid, p.title, '', COUNT(t.id), COALESCE(SUM(t.size), 0) FROM playlists p
         LEFT JOIN (SELECT DISTINCT playlist_id, track_id FROM playlist_entries) e ON e.playlist_id = p.id
         LEFT JOIN tracks t ON t.id = e.track_id AND t.missing_since IS NULL
         GROUP BY p.id ORDER BY p.title COLLATE NOCASE, p.id",
    )
}

/// The artists with songs here, their own or on an album of theirs.
pub fn artists(c: &Connection) -> anyhow::Result<Vec<Choice>> {
    choices(
        c,
        "SELECT a.norm, a.name, '', COUNT(*), SUM(t.size) FROM artists a
         JOIN (SELECT artist_id, track_id FROM track_artists
               UNION SELECT b.artist_id, t.id FROM albums b JOIN tracks t ON t.album_id = b.id) x ON x.artist_id = a.id
         JOIN tracks t ON t.id = x.track_id AND t.missing_since IS NULL
         GROUP BY a.id ORDER BY a.norm",
    )
}

pub fn albums(c: &Connection) -> anyhow::Result<Vec<Choice>> {
    choices(
        c,
        "SELECT b.key, b.title, b.artist_display, COUNT(*), SUM(t.size) FROM albums b
         JOIN tracks t ON t.album_id = b.id AND t.missing_since IS NULL
         GROUP BY b.id ORDER BY b.title COLLATE NOCASE, b.artist_display COLLATE NOCASE",
    )
}

/// Songs that are gone since the phone was last told.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gone {
    pub songs: usize,
    /// How many there were.
    pub of: usize,
    /// The music folder isn't there, or has nothing in it.
    pub folder: bool,
}

/// How a sync went, on the computer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    /// Changes of the phone came in (see [`Progress::now`]: also when the sync broke off later).
    pub changes: bool,
    /// The phone's library and songs stay as they were until the user says to go ahead.
    pub held: Option<Gone>,
    pub files: Report,
    /// Playlist edits that couldn't be made yet, and why.
    pub problems: Vec<String>,
}

/// How the last sync that got anywhere went, for later.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    /// (unix ms)
    pub at: i64,
    pub came: Came,
    pub files: Report,
    pub held: Option<Gone>,
    pub problems: Vec<String>,
    /// Why it ended early.
    pub broke: Option<String>,
}

/// A song that is gone from the music folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Missing {
    pub title: String,
    pub artist: String,
    /// In the music folder.
    pub path: String,
}

/// A phone that is paired.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Where it was last reached.
    pub address: Option<SocketAddr>,
    /// (unix ms)
    pub paired_at: i64,
    pub synced_at: Option<i64>,
    /// Bytes it has for songs: free, or taken by them already.
    pub room: Option<u64>,
    pub last: Option<Last>,
}

pub struct Computer {
    lib: Arc<Library>,
    pub(crate) me: Identity,
    /// What phones show it as.
    pub(crate) name: String,
    pub patience: Patience,
    trash: Trash,
    steps: Steps,
}

impl Computer {
    /// `me`: the same each time, or phones don't know this computer any more. `trash`: moves a
    /// playlist to the trash.
    pub fn new(lib: Arc<Library>, me: Identity, name: &str, trash: Trash, halt: Option<Halt>) -> Computer {
        Computer { lib, me, name: name.to_string(), patience: Patience::default(), trash, steps: Steps(halt) }
    }

    pub fn key(&self) -> Key {
        self.me.key()
    }

    pub fn library(&self) -> &Library {
        &self.lib
    }

    /// The phones that are paired.
    pub fn devices(&self) -> anyhow::Result<Vec<Device>> {
        devices(&self.lib)
    }

    fn set(&self, sql: &str, given: impl rusqlite::Params) -> anyhow::Result<()> {
        self.lib.in_transaction(|tx| Ok(tx.execute(sql, given).map(drop)?))
    }

    /// Know a phone from now on.
    pub fn add_device(&self, device: &str, name: &str) -> anyhow::Result<()> {
        self.set(
            "INSERT INTO devices(id, name, paired_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, paired_at = excluded.paired_at",
            params![device, name, now_ms()],
        )
    }

    /// Don't, any more. What is known of its changes stays, in case it is paired again.
    pub(crate) fn remove_device(&self, device: &str) -> anyhow::Result<()> {
        self.set("UPDATE devices SET paired_at = 0, address = '' WHERE id = ?1", [device])
    }

    /// It answered there.
    pub(crate) fn reached(&self, device: &str, at: SocketAddr) -> anyhow::Result<()> {
        self.set("UPDATE devices SET address = ?2 WHERE id = ?1 AND address != ?2", params![device, at.to_string()])
    }

    pub(crate) fn has_room(&self, device: &str, room: Option<u64>) -> anyhow::Result<()> {
        self.set("UPDATE devices SET room = ?2 WHERE id = ?1 AND room IS NOT ?2", params![device, room.map(|n| n as i64)])
    }

    /// Connect to a phone at the first of these addresses where it is.
    pub(crate) fn dial(&self, device: &str, at: &[SocketAddr], progress: &Progress) -> anyhow::Result<(ToPhone, SocketAddr)> {
        let key = device.parse()?;
        let mut why = anyhow::Error::from(Unreachable);
        for &at in at {
            progress.go_on()?;
            match connect_with(at, &self.me, &key, &self.patience, &|s| progress.uses(s)) {
                Ok(s) => return Ok((s, at)),
                // That something else answers says more than that nothing does.
                Err(e) if !e.is::<Unreachable>() && !why.is::<NotPaired>() => why = e,
                Err(_) => {}
            }
        }
        progress.go_on()?;
        Err(why)
    }

    /// Sync with a phone at one of these addresses, or where it was last.
    /// `agreed`: see [`Computer::sync`].
    pub fn sync_at(&self, device: &str, at: &[SocketAddr], agreed: Option<usize>, progress: &Progress) -> anyhow::Result<Outcome> {
        let known = self.devices()?.into_iter().find(|d| d.id == device).ok_or_else(|| anyhow::anyhow!("that phone isn't paired"))?;
        let mut at = at.to_vec();
        at.extend(known.address.filter(|a| !at.contains(a)));
        let (first, at) = self.dial(device, &at, progress).inspect_err(|_| progress.ended())?;
        self.reached(device, at)?;
        let (first, key) = (Mutex::new(Some(first)), device.parse()?);
        let more = || match first.lock().unwrap_or_else(PoisonError::into_inner).take() {
            Some(s) => Ok(s),
            None => connect_with(at, &self.me, &key, &self.patience, &|s| progress.uses(s)).map_err(io::Error::other),
        };
        let result = self.sync(device, &more, agreed, progress);
        progress.ended();
        result
    }

    pub fn selection(&self, device: &str) -> anyhow::Result<Selection> {
        let c = self.lib.reader()?;
        let text: Option<String> = c.query_row("SELECT selection FROM devices WHERE id = ?1", [device], |r| r.get(0)).optional()?;
        Ok(text.filter(|t| !t.is_empty()).map_or(Ok(Selection::default()), |t| serde_json::from_str(&t))?)
    }

    pub fn select(&self, device: &str, s: &Selection) -> anyhow::Result<()> {
        self.lib.in_transaction(|tx| {
            tx.execute("UPDATE devices SET selection = ?2 WHERE id = ?1", params![device, serde_json::to_string(s)?])?;
            Ok(())
        })
    }

    /// Sync with a phone. `connect` opens a connection to it: one, and a few more for the songs.
    /// `agreed`: the user was asked about so many songs that are gone, and said the phone can
    /// delete them too. (With more gone by now, they are asked again.)
    pub fn sync<S: Read + Write>(
        &self,
        device: &str,
        connect: &(dyn Fn() -> io::Result<S> + Sync),
        agreed: Option<usize>,
        progress: &Progress,
    ) -> anyhow::Result<Outcome> {
        let mut link = Link::new(connect()?);
        let result = self.talk(device, &mut link, connect, agreed, progress).map_err(|e| {
            if progress.is_stopped() {
                Stopped.into()
            } else if refused(&e) {
                NotPaired::Refused.into()
            } else {
                e
            }
        });
        if !matches!(&result, Err(e) if e.is::<Halted>())
            && let Err(e) = self.note(device, &result, progress)
        {
            tracing::warn!("how the sync went could not be kept: {e:#}");
        }
        if let Err(e) = &result
            && !e.is::<Halted>()
        {
            let _ = link.send(&Message::Problem(format!("{e:#}")));
        }
        result
    }

    /// Keep how it went. (Nothing, when it broke off before anything was done.)
    fn note(&self, device: &str, result: &anyhow::Result<Outcome>, progress: &Progress) -> anyhow::Result<()> {
        let now = progress.now();
        let mut last = Last { at: now_ms(), came: now.came, ..Default::default() };
        match result {
            Ok(o) => (last.files, last.held, last.problems) = (o.files.clone(), o.held.clone(), o.problems.clone()),
            Err(_) if now.stage < Stage::Library && !now.came.any() => return Ok(()),
            Err(e) => {
                last.files = Report { copied: now.songs, bytes: now.bytes, ..Default::default() };
                last.broke = Some(format!("{e:#}"));
            }
        }
        self.set("UPDATE devices SET last = ?2 WHERE id = ?1", params![device, serde_json::to_string(&last)?])
    }

    /// Would the next sync have to ask about songs that are gone?
    pub fn held(&self, device: &str) -> anyhow::Result<Option<Gone>> {
        let c = self.lib.reader()?;
        self.gone(&c, &told(&c, device)?)
    }

    /// The songs the phone knows of that are gone here.
    pub fn missing(&self, device: &str) -> anyhow::Result<Vec<Missing>> {
        let c = self.lib.reader()?;
        let mut q = c.prepare(
            "SELECT title, artist_display, path FROM tracks
             WHERE missing_since IS NOT NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY path",
        )?;
        let told = Some(told(&c, device)?).filter(|t| !t.is_empty()).unwrap_or_else(|| "[]".into());
        Ok(q.query_map([told], |r| Ok(Missing { title: r.get(0)?, artist: r.get(1)?, path: r.get(2)? }))?.collect::<Result<_, _>>()?)
    }

    fn talk<S: Read + Write>(&self, device: &str, link: &mut Link<S>, connect: &(dyn Fn() -> io::Result<S> + Sync), agreed: Option<usize>, progress: &Progress) -> anyhow::Result<Outcome> {
        let c = self.lib.reader()?;
        let told = told(&c, device)?;
        let hello = |kind| Message::Hello { protocol: PROTOCOL, computer: self.me.key().to_string(), device: device.to_string(), kind };

        let sent = now_ms();
        link.send(&hello(Kind::Sync))?;
        let (offset, database, has) = match link.recv()? {
            Message::Welcome { protocol, device: d, now, database, library, room } => {
                anyhow::ensure!(protocol == PROTOCOL && d == device, "that isn't the phone that was paired");
                // Halfway between asking and hearing is when it looked at its clock.
                let offset = (sent + now_ms()) / 2 - now;
                self.has_room(device, room)?;
                (offset, database, library)
            }
            m => return Err(unexpected(&m)),
        };
        progress.stage(Stage::Changes);
        let before = last_applied(&c, device)?;
        link.send(&Message::Since { n: before, offset })?;
        let mut out = Outcome::default();
        self.take_in(device, link, offset, before, &mut out, progress)?;
        out.changes = last_applied(&c, device)? != before;

        anyhow::ensure!(database >= db::VERSION, "Vinile on the phone is older than on the computer: update it there to get the library");
        if let Some(gone) = self.gone(&c, &told)?
            && agreed.is_none_or(|n| n < gone.songs)
        {
            link.send(&Message::Held)?;
            out.held = Some(gone);
            return Ok(out);
        }

        progress.stage(Stage::Library);
        let (snapshot, hash) = self.snapshot(device)?;
        let (chosen, here) = {
            let s = Connection::open_with_flags(&snapshot.0, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            (self.selection(device)?.tracks(&s)?, Selection { everything: true, ..Default::default() }.tracks(&s)?)
        };
        let (size, same) = (fs::metadata(&snapshot.0)?.len(), hash == has);
        link.send(&Message::Library { size, hash, same, chosen })?;
        if !same {
            link.send_data(&mut File::open(&snapshot.0)?, size, &|| true, &mut |_| Ok(progress.go_on()?))?;
        }
        drop(snapshot);
        match link.recv()? {
            Message::Ready => {}
            m => return Err(unexpected(&m)),
        }
        self.steps.reach("library sent")?;
        self.lib.in_transaction(|tx| {
            tx.execute("UPDATE devices SET told = ?2 WHERE id = ?1", params![device, serde_json::to_string(&here)?])?;
            Ok(())
        })?;

        progress.stage(Stage::Copying);
        out.files = std::thread::scope(|scope| {
            self.serve(link, progress, &mut |n| {
                for _ in 0..n.min(8) {
                    scope.spawn(|| {
                        // Without it, the others do its part.
                        let help = || -> anyhow::Result<Report> {
                            let mut link = Link::new(connect()?);
                            link.send(&hello(Kind::Files))?;
                            self.serve(&mut link, progress, &mut |_| {})
                        };
                        if let Err(e) = help() {
                            tracing::info!("a connection for songs ended early: {e:#}");
                        }
                    });
                }
            })
        })?;
        self.lib.in_transaction(|tx| Ok(tx.execute("UPDATE devices SET synced_at = ?2 WHERE id = ?1", params![device, now_ms()]).map(drop)?))?;
        link.send(&Message::Bye)?;
        Ok(out)
    }

    /// What was done on the phone, after change number `had`.
    fn take_in<S: Read + Write>(&self, device: &str, link: &mut Link<S>, offset: i64, mut had: i64, out: &mut Outcome, progress: &Progress) -> anyhow::Result<()> {
        let mut heads = HashMap::new();
        let problems = RefCell::new(Vec::new());
        let lists = Files { trash: &self.trash };
        let none = HashMap::new();
        let mut target = Target {
            lib: &self.lib,
            device,
            lists: &lists,
            now: now_ms(),
            offset,
            own_ids: false,
            again: 0,
            heads: &none,
            steps: &self.steps,
            problems: &problems,
        };
        target.apply_waiting()?;
        loop {
            match link.recv()? {
                Message::Playlist(h) => {
                    heads.insert(h.uid.clone(), h);
                }
                Message::Changes { list, again, more } => {
                    (target.now, target.again) = (now_ms(), again);
                    let n = Target { heads: &heads, ..target }.apply(&list)?;
                    progress.came(list.iter().filter(|c| (had + 1..=n).contains(&c.n)));
                    had = n;
                    link.send(&Message::Took { n })?;
                    if !more {
                        break;
                    }
                }
                m => return Err(unexpected(&m)),
            }
        }
        out.problems = problems.take();
        Ok(())
    }

    /// Are many of the songs the phone knows of gone?
    fn gone(&self, c: &Connection, told: &str) -> anyhow::Result<Option<Gone>> {
        if told.is_empty() {
            return Ok(None);
        }
        let count = |sql: &str| c.query_row(sql, [told], |r| r.get::<_, i64>(0)).map(|n| n as usize);
        let songs = count("SELECT COUNT(*) FROM tracks WHERE missing_since IS NOT NULL AND id IN (SELECT value FROM json_each(?1))")?;
        let of = count("SELECT json_array_length(?1)")?;
        let left: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM tracks WHERE missing_since IS NULL)", [], |r| r.get(0))?;
        let folder = of > 0 && fs::read_dir(self.lib.root()).map_or(true, |mut d| d.next().is_none());
        Ok((songs > MANY_GONE || (songs > 0 && !left) || folder).then_some(Gone { songs, of, folder }))
    }

    /// The library as the phone gets it: all of it, but what only concerns this computer. The
    /// same library gives the same file.
    fn snapshot(&self, device: &str) -> anyhow::Result<(Temp, String)> {
        fs::create_dir_all(&self.lib.paths().cache)?;
        // The same name each time: one that a crash left is replaced. (A phone does one sync at a time.)
        let name = format!(".vinile-phone-{:016x}.db", xxh3_64(device.as_bytes()));
        let out = Temp(self.lib.paths().cache.join(name));
        out.clear();
        Connection::open_with_flags(self.lib.paths().db(), OpenFlags::SQLITE_OPEN_READ_ONLY)?.execute("VACUUM INTO ?1", [out.0.to_string_lossy()])?;
        let c = Connection::open(&out.0)?;
        c.execute_batch("PRAGMA secure_delete = ON; PRAGMA foreign_keys = OFF; BEGIN; DELETE FROM scrobbles; DELETE FROM device_waiting;")?;
        c.execute("DELETE FROM device_playlists WHERE device != ?1", [device])?;
        c.execute("DELETE FROM devices WHERE id != ?1", [device])?;
        c.execute("UPDATE devices SET name = '', address = '', selection = '', told = '', room = NULL, last = '', paired_at = 0, synced_at = NULL", [])?;
        // Without the pages that emptied: how many there are would make each file another one.
        c.execute_batch("COMMIT; VACUUM")?;
        c.close().map_err(|(_, e)| e)?;
        let (mut f, mut hash, mut buf) = (File::open(&out.0)?, Xxh3::new(), vec![0; 1 << 20]);
        loop {
            match f.read(&mut buf)? {
                0 => break,
                n => hash.update(&buf[..n]),
            }
        }
        Ok((out, format!("{:016x}", hash.digest())))
    }

    /// Hand out songs and pictures until the phone has them all.
    fn serve<S: Read + Write>(&self, link: &mut Link<S>, progress: &Progress, more: &mut dyn FnMut(usize)) -> anyhow::Result<Report> {
        let c = self.lib.reader()?;
        let paths = self.lib.paths();
        loop {
            progress.go_on()?;
            match link.recv()? {
                Message::File { path, size, mtime_ns } => {
                    // Only songs of the library, and only as the phone's copy of it knows them.
                    let known: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM tracks WHERE path = ?1 AND missing_since IS NULL)", [&path], |r| r.get(0))?;
                    let is = |m: &fs::Metadata| (m.len() as i64, m.mtime() * 1_000_000_000 + m.mtime_nsec()) == (size, mtime_ns);
                    let abs = self.lib.root().join(&path);
                    let file = if known { File::open(&abs).ok().filter(|f| f.metadata().is_ok_and(|m| m.is_file() && is(&m))) } else { None };
                    let mut song = progress.song(size.max(0) as u64);
                    match file {
                        None => link.send(&Message::No)?,
                        Some(mut f) => {
                            link.send(&Message::Data { size: size as u64 })?;
                            let unchanged = || fs::metadata(&abs).is_ok_and(|m| is(&m));
                            link.send_data(&mut f, size as u64, &unchanged, &mut |n| {
                                song.sent(n);
                                Ok(progress.go_on()?)
                            })?;
                        }
                    }
                    song.done();
                }
                Message::Pictures(names) => {
                    for name in names {
                        let at = picture(&paths.cache.join("art"), &paths.cache.join("artist-banners"), &paths.data.join("playlist-covers"), &name);
                        match at.and_then(|p| fs::read(p).ok()) {
                            None => link.send(&Message::No)?,
                            Some(bytes) => {
                                link.send(&Message::Data { size: bytes.len() as u64 })?;
                                link.send_data(&mut &bytes[..], bytes.len() as u64, &|| true, &mut |_| Ok(()))?;
                            }
                        }
                    }
                }
                Message::Copying { songs, bytes } => progress.to_copy(songs, bytes),
                Message::Connections(n) => more(n),
                Message::Still => {}
                Message::Done(report) => return Ok(report),
                m => return Err(unexpected(&m)),
            }
        }
    }
}

/// The phones that are paired with this library's computer.
pub fn devices(lib: &Library) -> anyhow::Result<Vec<Device>> {
    let c = lib.reader()?;
        let mut q = c.prepare("SELECT id, name, address, paired_at, synced_at, room, last FROM devices WHERE paired_at > 0 ORDER BY paired_at")?;
        let row = |r: &rusqlite::Row| {
            let address = r.get::<_, String>(2)?.parse().ok();
            let last = serde_json::from_str(&r.get::<_, String>(6)?).ok();
            let room = r.get::<_, Option<i64>>(5)?.map(|n| n as u64);
            Ok(Device { id: r.get(0)?, name: r.get(1)?, address, paired_at: r.get(3)?, synced_at: r.get(4)?, room, last })
        };
        Ok(q.query_map([], row)?.collect::<Result<_, _>>()?)
}

/// The tracks a phone that is paired was last told are here (JSON).
fn told(c: &Connection, device: &str) -> anyhow::Result<String> {
    let told = c.query_row("SELECT told FROM devices WHERE id = ?1 AND paired_at > 0", [device], |r| r.get(0)).optional()?;
    told.ok_or_else(|| anyhow::anyhow!("that phone isn't paired"))
}

/// A file removed when it isn't needed any more.
struct Temp(PathBuf);

impl Temp {
    fn clear(&self) {
        let _ = fs::remove_file(&self.0);
        let side = |s: &str| PathBuf::from(format!("{}{s}", self.0.display()));
        for f in [side("-journal"), side("-wal"), side("-shm")] {
            if Path::exists(&f) {
                let _ = fs::remove_file(f);
            }
        }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        self.clear();
    }
}
