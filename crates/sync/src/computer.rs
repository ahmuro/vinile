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
use crate::secure::{NotPaired, Patience, ToPhone, Unreachable, connect};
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
}

/// Songs that are gone since the phone was last told.
#[derive(Debug, Clone, PartialEq)]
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
    /// Changes of the phone that came in (the library on screen has to be read again).
    pub changes: bool,
    /// The phone's library and songs stay as they were until the user says to go ahead.
    pub held: Option<Gone>,
    pub files: Report,
    /// Playlist edits that couldn't be made yet, and why.
    pub problems: Vec<String>,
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

    /// The phones that are paired.
    pub fn devices(&self) -> anyhow::Result<Vec<Device>> {
        let c = self.lib.reader()?;
        let mut q = c.prepare("SELECT id, name, address, paired_at, synced_at FROM devices WHERE paired_at > 0 ORDER BY paired_at")?;
        let row = |r: &rusqlite::Row| {
            let address = r.get::<_, String>(2)?.parse().ok();
            Ok(Device { id: r.get(0)?, name: r.get(1)?, address, paired_at: r.get(3)?, synced_at: r.get(4)? })
        };
        Ok(q.query_map([], row)?.collect::<Result<_, _>>()?)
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

    /// Connect to a phone at the first of these addresses where it is.
    pub(crate) fn dial(&self, device: &str, at: &[SocketAddr]) -> anyhow::Result<(ToPhone, SocketAddr)> {
        let key = device.parse()?;
        let mut why = anyhow::Error::from(Unreachable);
        for &at in at {
            match connect(at, &self.me, &key, &self.patience) {
                Ok(s) => return Ok((s, at)),
                // That something else answers says more than that nothing does.
                Err(e) if !e.is::<Unreachable>() && !why.is::<NotPaired>() => why = e,
                Err(_) => {}
            }
        }
        Err(why)
    }

    /// Sync with a phone at one of these addresses, or where it was last.
    /// `go_ahead`: see [`Computer::sync`].
    pub fn sync_at(&self, device: &str, at: &[SocketAddr], go_ahead: bool) -> anyhow::Result<Outcome> {
        let known = self.devices()?.into_iter().find(|d| d.id == device).ok_or_else(|| anyhow::anyhow!("that phone isn't paired"))?;
        let mut at = at.to_vec();
        at.extend(known.address.filter(|a| !at.contains(a)));
        let (first, at) = self.dial(device, &at)?;
        self.reached(device, at)?;
        let (first, key) = (Mutex::new(Some(first)), device.parse()?);
        let more = || match first.lock().unwrap_or_else(PoisonError::into_inner).take() {
            Some(s) => Ok(s),
            None => connect(at, &self.me, &key, &self.patience).map_err(io::Error::other),
        };
        self.sync(device, &more, go_ahead)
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
    /// `go_ahead`: the user was asked about the songs that are gone, and said yes.
    pub fn sync<S: Read + Write>(&self, device: &str, connect: &(dyn Fn() -> io::Result<S> + Sync), go_ahead: bool) -> anyhow::Result<Outcome> {
        let mut link = Link::new(connect()?);
        let result = self.talk(device, &mut link, connect, go_ahead);
        if let Err(e) = &result
            && !e.is::<Halted>()
        {
            let _ = link.send(&Message::Problem(format!("{e:#}")));
        }
        result
    }

    fn talk<S: Read + Write>(&self, device: &str, link: &mut Link<S>, connect: &(dyn Fn() -> io::Result<S> + Sync), go_ahead: bool) -> anyhow::Result<Outcome> {
        let c = self.lib.reader()?;
        let told: Option<String> = c.query_row("SELECT told FROM devices WHERE id = ?1 AND paired_at > 0", [device], |r| r.get(0)).optional()?;
        let told = told.ok_or_else(|| anyhow::anyhow!("that phone isn't paired"))?;
        let hello = |kind| Message::Hello { protocol: PROTOCOL, computer: self.me.key().to_string(), device: device.to_string(), kind };

        let sent = now_ms();
        link.send(&hello(Kind::Sync))?;
        let (offset, database, has) = match link.recv()? {
            Message::Welcome { protocol, device: d, now, database, library } => {
                anyhow::ensure!(protocol == PROTOCOL && d == device, "that isn't the phone that was paired");
                // Halfway between asking and hearing is when it looked at its clock.
                ((sent + now_ms()) / 2 - now, database, library)
            }
            m => return Err(unexpected(&m)),
        };
        let before = last_applied(&c, device)?;
        link.send(&Message::Since { n: before, offset })?;
        let mut out = Outcome::default();
        self.take_in(device, link, offset, &mut out)?;
        out.changes = last_applied(&c, device)? != before;

        anyhow::ensure!(database >= db::VERSION, "Vinile on the phone is older than on the computer: update it there to get the library");
        if let Some(gone) = self.gone(&c, &told)?
            && !go_ahead
        {
            link.send(&Message::Held)?;
            out.held = Some(gone);
            return Ok(out);
        }

        let (snapshot, hash) = self.snapshot(device)?;
        let (chosen, here) = {
            let s = Connection::open_with_flags(&snapshot.0, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            (self.selection(device)?.tracks(&s)?, Selection { everything: true, ..Default::default() }.tracks(&s)?)
        };
        let (size, same) = (fs::metadata(&snapshot.0)?.len(), hash == has);
        link.send(&Message::Library { size, hash, same, chosen })?;
        if !same {
            link.send_data(&mut File::open(&snapshot.0)?, size, &|| true)?;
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

        out.files = std::thread::scope(|scope| {
            self.serve(link, &mut |n| {
                for _ in 0..n.min(8) {
                    scope.spawn(|| {
                        // Without it, the others do its part.
                        let help = || -> anyhow::Result<Report> {
                            let mut link = Link::new(connect()?);
                            link.send(&hello(Kind::Files))?;
                            self.serve(&mut link, &mut |_| {})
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

    /// What was done on the phone.
    fn take_in<S: Read + Write>(&self, device: &str, link: &mut Link<S>, offset: i64, out: &mut Outcome) -> anyhow::Result<()> {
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
        c.execute("UPDATE devices SET name = '', address = '', selection = '', told = '', paired_at = 0, synced_at = NULL", [])?;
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
    fn serve<S: Read + Write>(&self, link: &mut Link<S>, more: &mut dyn FnMut(usize)) -> anyhow::Result<Report> {
        let c = self.lib.reader()?;
        let paths = self.lib.paths();
        loop {
            match link.recv()? {
                Message::File { path, size, mtime_ns } => {
                    // Only songs of the library, and only as the phone's copy of it knows them.
                    let known: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM tracks WHERE path = ?1 AND missing_since IS NULL)", [&path], |r| r.get(0))?;
                    let is = |m: &fs::Metadata| (m.len() as i64, m.mtime() * 1_000_000_000 + m.mtime_nsec()) == (size, mtime_ns);
                    let abs = self.lib.root().join(&path);
                    let file = if known { File::open(&abs).ok().filter(|f| f.metadata().is_ok_and(|m| m.is_file() && is(&m))) } else { None };
                    match file {
                        None => link.send(&Message::No)?,
                        Some(mut f) => {
                            link.send(&Message::Data { size: size as u64 })?;
                            link.send_data(&mut f, size as u64, &|| fs::metadata(&abs).is_ok_and(|m| is(&m)))?;
                        }
                    }
                }
                Message::Pictures(names) => {
                    for name in names {
                        let at = picture(&paths.cache.join("art"), &paths.cache.join("artist-banners"), &paths.data.join("playlist-covers"), &name);
                        match at.and_then(|p| fs::read(p).ok()) {
                            None => link.send(&Message::No)?,
                            Some(bytes) => {
                                link.send(&Message::Data { size: bytes.len() as u64 })?;
                                link.send_data(&mut &bytes[..], bytes.len() as u64, &|| true)?;
                            }
                        }
                    }
                }
                Message::Connections(n) => more(n),
                Message::Still => {}
                Message::Done(report) => return Ok(report),
                m => return Err(unexpected(&m)),
            }
        }
    }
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
