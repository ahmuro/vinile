//! The phone's side of Vinile, as one object the app keeps for as long as it runs: its library,
//! what is done on it, and the door its computer knocks at.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use vinile_sync::listen::PORT;
use vinile_sync::{Event, Invitation, Listener, Patience, Phone, PhoneOptions, files, phone, progress};

use crate::CoreError;

/// What happened at the door.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum News {
    /// What to tell the network has changed: see [`Core::announcement`].
    Announce,
    Paired { computer: String },
    /// The computer doesn't know this phone any more.
    Unpaired,
    SyncStarted,
    Synced,
    /// The sync ended early. `lost`: the connection broke off, so it is worth another try.
    Broke { why: String, lost: bool },
}

/// Hears the news, on a thread of the Rust side.
#[uniffi::export(with_foreign)]
pub trait Watcher: Send + Sync {
    fn heard(&self, news: News);
}

/// What the phone tells the network (DNS-SD).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Announcement {
    pub service: String,
    pub port: u16,
    pub text: Vec<Text>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Text {
    pub key: String,
    pub value: String,
}

/// The last sync that went through.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Last {
    /// Unix ms.
    pub at: i64,
    /// What came.
    pub copied: u32,
    pub removed: u32,
    pub later: u32,
    pub failed: u32,
    /// Nothing was copied for want of space: bytes needed, and free.
    pub need: Option<u64>,
    pub free: Option<u64>,
    /// What went to the computer.
    pub plays: u32,
    pub likes: u32,
    pub playlists: u32,
    pub others: u32,
    /// Many songs are gone on the computer: it asks there before anything changes here.
    pub held: bool,
}

/// What there is.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct State {
    /// The name of the computer it is paired with.
    pub computer: Option<String>,
    /// Where the computer can reach it, to be typed in there. `None`: nowhere.
    pub address: Option<String>,
    /// A code was scanned, and the computer that showed it hasn't come yet.
    pub invited: bool,
    /// Songs that are here, and their bytes.
    pub songs: u32,
    pub bytes: u64,
    pub free: Option<u64>,
    /// Songs something else on the phone deleted.
    pub missing: u32,
    pub last: Option<Last>,
}

/// How far the copying is.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Copying {
    pub songs: u32,
    pub of_songs: u32,
    pub bytes: u64,
    pub of_bytes: u64,
    /// Songs this sync copies.
    pub new: u32,
}

/// Covers to show while the songs come in, the most played first.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Wall {
    /// Files. Those still to come aren't in it.
    pub covers: Vec<String>,
    /// Of the first: "#rrggbb".
    pub tint: Option<String>,
    pub accent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Song {
    pub id: i64,
    pub title: String,
    pub artist: String,
    /// The file of its cover.
    pub cover: Option<String>,
}

#[derive(uniffi::Object)]
pub struct Core {
    pub(crate) phone: Arc<Phone>,
    watcher: Arc<dyn Watcher>,
    door: Mutex<Option<Listener>>,
    /// The code that was scanned, and until when it is good. (The door is another one after the
    /// Wi-Fi changed.)
    invited: Arc<Mutex<Option<(Invitation, Instant)>>>,
    patience: Duration,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn small(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Albums credit several artists with ";" in between.
pub(crate) fn artists(s: &str) -> String {
    s.split(';').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}

impl From<phone::Last> for Last {
    fn from(l: phone::Last) -> Last {
        let (files::Report { copied, removed, later, failed, no_space, .. }, progress::Came { plays, likes, playlists, others }) = (l.files, l.went);
        Last {
            at: l.at,
            copied: small(copied),
            removed: small(removed),
            later: small(later),
            failed: small(failed.len()),
            need: no_space.map(|s| s.0),
            free: no_space.map(|s| s.1),
            plays: small(plays),
            likes: small(likes),
            playlists: small(playlists),
            others: small(others),
            held: l.held,
        }
    }
}

#[uniffi::export]
impl Core {
    /// `dir`: Vinile's own data, private to it. `music`: its folder for the songs. `name`: what
    /// the computer calls this phone.
    #[uniffi::constructor]
    pub fn open(dir: String, music: String, name: String, watcher: Arc<dyn Watcher>) -> Result<Arc<Core>, CoreError> {
        crate::log::start();
        let mut o = PhoneOptions::new(Path::new(&dir), Path::new(&music));
        o.name = name;
        let phone = Arc::new(Phone::open(o)?);
        Ok(Arc::new(Core { phone, watcher, door: Mutex::default(), invited: Arc::default(), patience: Patience::default().code }))
    }

    pub fn state(&self) -> Result<State, CoreError> {
        let (songs, bytes) = self.phone.stored()?;
        Ok(State {
            computer: self.phone.computer()?.map(|(_, name)| name),
            address: lock(&self.door).as_ref().map(|d| shown(d.address())),
            invited: self.invitation().is_some(),
            songs: small(songs),
            bytes,
            free: self.phone.free(),
            missing: small(self.phone.missing()?.len()),
            last: self.phone.last()?.map(Last::from),
        })
    }

    /// Of the sync under way, once it copies something. (Cheap enough to ask several times a
    /// second.)
    pub fn copying(&self) -> Option<Copying> {
        let c = self.phone.copying()?;
        Some(Copying { songs: small(c.songs), of_songs: small(c.of_songs), bytes: c.bytes, of_bytes: c.of_bytes, new: small(c.new) })
    }

    // ------------------------------------------------------------------ the door

    /// Be there for the computer, at this address of the phone. It asks for a sync, too.
    pub fn listen(&self, address: String) -> Result<(), CoreError> {
        let ip: IpAddr = address.parse().map_err(anyhow::Error::from)?;
        let mut door = lock(&self.door);
        // (The old one first: it has the port.)
        *door = None;
        let (watcher, invited) = (self.watcher.clone(), self.invited.clone());
        let open = || {
            let (watcher, invited) = (watcher.clone(), invited.clone());
            Listener::open(self.phone.clone(), SocketAddr::new(ip, PORT), Patience::default(), move |e| {
                watcher.heard(match e {
                    Event::Announce => News::Announce,
                    Event::Paired(computer) => {
                        *lock(&invited) = None;
                        News::Paired { computer }
                    }
                    Event::Unpaired => News::Unpaired,
                    Event::SyncStarted => News::SyncStarted,
                    Event::Synced(Ok(_)) => News::Synced,
                    Event::Synced(Err(b)) => News::Broke { why: b.why, lost: b.lost },
                });
            })
        };
        let d = open().map_err(anyhow::Error::from)?;
        if let Some(i) = self.invitation() {
            d.pair(i);
        }
        tracing::info!("listening at {}", d.address());
        *door = Some(d);
        Ok(())
    }

    /// Not any more. What is under way goes on to its end.
    pub fn stop_listening(&self) {
        *lock(&self.door) = None;
    }

    /// `None`: nothing, there is no door or nobody to open it for.
    pub fn announcement(&self) -> Option<Announcement> {
        let door = lock(&self.door);
        let a = door.as_ref()?.announcement()?;
        let text = a.text().into_iter().map(|(key, value)| Text { key: key.into(), value }).collect();
        Some(Announcement { service: vinile_sync::listen::SERVICE.into(), port: a.port, text })
    }

    /// Ask the computer to sync. `by_hand`: the user pressed the button.
    pub fn want_sync(&self, by_hand: bool) {
        if let Some(d) = lock(&self.door).as_ref() {
            d.want_sync(by_hand);
        }
    }

    // ------------------------------------------------------------------ pairing

    /// The code was scanned: wait for the computer that showed it.
    pub fn pair(&self, code: String) -> Result<(), CoreError> {
        let i = Invitation::read(&code)?;
        *lock(&self.invited) = Some((i.clone(), Instant::now() + self.patience));
        if let Some(d) = lock(&self.door).as_ref() {
            d.pair(i);
        }
        Ok(())
    }

    pub fn stop_pairing(&self) {
        *lock(&self.invited) = None;
        if let Some(d) = lock(&self.door).as_ref() {
            d.stop_pairing();
        }
    }

    /// Follow no computer any more. The library and the songs stay.
    pub fn unpair(&self) -> Result<(), CoreError> {
        self.phone.unpair()?;
        self.watcher.heard(News::Announce);
        Ok(())
    }

    // ------------------------------------------------------------------ what came

    /// Up to `most` covers.
    pub fn wall(&self, most: u32) -> Result<Wall, CoreError> {
        let Some(lib) = self.phone.library() else { return Ok(Wall { covers: Vec::new(), tint: None, accent: None }) };
        let (covers, colours) = wall(&lib.reader()?, &lib.paths().cache.join("art"), most as usize).map_err(anyhow::Error::from)?;
        let (tint, accent) = colours.unzip();
        Ok(Wall { covers, tint: tint.flatten(), accent: accent.flatten() })
    }

    /// The songs something else on the phone deleted.
    pub fn missing(&self) -> Result<Vec<Song>, CoreError> {
        let ids = self.phone.missing()?;
        let Some(lib) = self.phone.library() else { return Ok(Vec::new()) };
        Ok(songs(&lib.reader()?, &lib.paths().cache.join("art"), &ids).map_err(anyhow::Error::from)?)
    }

    /// Copy these of them again at the next sync. `None`: all.
    pub fn copy_again(&self, songs: Option<Vec<i64>>) -> Result<(), CoreError> {
        let songs = songs.map_or_else(|| self.phone.missing(), Ok)?;
        Ok(self.phone.copy_again(&songs)?)
    }
}

impl Core {
    /// The code that was scanned, as long as it is good.
    fn invitation(&self) -> Option<Invitation> {
        lock(&self.invited).as_ref().filter(|(_, until)| Instant::now() < *until).map(|(i, _)| i.clone())
    }
}

/// An address to type in: the port only if it isn't the usual one.
fn shown(a: SocketAddr) -> String {
    if a.port() == PORT { a.ip().to_string() } else { a.to_string() }
}

fn cover(art: &Path, hash: &str, size: u32) -> Option<String> {
    let f = art.join(format!("{hash}-{size}.jpg"));
    f.is_file().then(|| f.to_string_lossy().into_owned())
}

type Colours = Option<(Option<String>, Option<String>)>;

fn wall(c: &Connection, art: &Path, most: usize) -> rusqlite::Result<(Vec<String>, Colours)> {
    let mut q = c.prepare(
        "SELECT t.art_hash, w.tint, w.accent FROM tracks t JOIN artwork w ON w.hash = t.art_hash
         LEFT JOIN play_events p ON p.track_id = t.id AND p.counted = 1
         WHERE t.missing_since IS NULL GROUP BY t.art_hash ORDER BY COUNT(p.track_id) DESC, MIN(t.id)",
    )?;
    let mut rows = q.query([])?;
    let (mut covers, mut colours) = (Vec::new(), None);
    while covers.len() < most
        && let Some(r) = rows.next()?
    {
        if let Some(f) = cover(art, &r.get::<_, String>(0)?, 300) {
            covers.push(f);
            if colours.is_none() {
                colours = Some((r.get(1)?, r.get(2)?));
            }
        }
    }
    Ok((covers, colours))
}

fn songs(c: &Connection, art: &Path, ids: &[i64]) -> rusqlite::Result<Vec<Song>> {
    let mut q = c.prepare("SELECT title, artist_display, art_hash FROM tracks WHERE id = ?1")?;
    ids.iter()
        .map(|&id| {
            q.query_row([id], |r| {
                let hash: Option<String> = r.get(2)?;
                Ok(Song { id, title: r.get(0)?, artist: artists(&r.get::<_, String>(1)?), cover: hash.and_then(|h| cover(art, &h, 104)) })
            })
        })
        .collect()
}
