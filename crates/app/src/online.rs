//! Online features, run on three worker threads that report back over one channel:
//! lyrics (file → cache → LRCLIB), artist pictures (looked up as artists come into view, plus a
//! slow background pass) and scrobbling to Last.fm, Libre.fm and ListenBrainz (sign-in, now
//! playing, a queue per service, history import).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use vinile_library::{Library, contained};
use vinile_library::online::{CachedLyrics, QueuedScrobble};
use vinile_online::lastfm::{Credentials, Endpoint, LASTFM, LIBREFM, LastFm};
use vinile_online::listenbrainz::ListenBrainz;
use vinile_online::scrobble::{Scrobble, ServiceError, TrackInfo};
use vinile_online::{Http, images, lrclib, name_key};

use crate::art::Art;
use crate::lyrics::{Body, Lyrics, Source, parse_lrc};
use crate::palette::Palette;
use crate::secrets::Secrets;

/// Retry artists without a picture after this long.
const RETRY_PICTURES_MS: i64 = 30 * 86_400_000;
/// Ask LRCLIB again for tracks it had nothing for after this long.
const RETRY_LYRICS_MS: i64 = 14 * 86_400_000;
/// Background picture lookups wait this long between artists.
const BACKGROUND_GAP: Duration = Duration::from_millis(1500);

// ---------------------------------------------------------------------------- events

/// The services plays can be sent to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    LastFm,
    LibreFm,
    ListenBrainz,
}

impl Service {
    pub const ALL: [Service; 3] = [Service::LastFm, Service::LibreFm, Service::ListenBrainz];

    /// Its name in the database queue and in the keyring.
    pub fn id(self) -> &'static str {
        match self {
            Service::LastFm => "lastfm",
            Service::LibreFm => "librefm",
            Service::ListenBrainz => "listenbrainz",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Service::LastFm => "Last.fm",
            Service::LibreFm => "Libre.fm",
            Service::ListenBrainz => "ListenBrainz",
        }
    }

    fn ix(self) -> usize {
        self as usize
    }

    /// Last.fm and Libre.fm speak the same API.
    fn endpoint(self) -> Option<Endpoint> {
        match self {
            Service::LastFm => Some(LASTFM),
            Service::LibreFm => Some(LIBREFM),
            Service::ListenBrainz => None,
        }
    }
}

/// Libre.fm takes any API key and does not check signatures: these only name the app. Kept
/// as they were before the rename to Vinile: Libre.fm sessions were made with them.
const LIBREFM_KEY: &str = "sonance-music-player-librefm-key";
const LIBREFM_SECRET: &str = "sonance-music-player-librefm-sec";

#[derive(Debug, Clone, Default)]
pub struct Account {
    pub user: Option<String>,
    pub waiting_for_browser: bool,
    /// Plays waiting to be sent.
    pub queued: i64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ScrobbleState {
    pub accounts: [Account; 3],
    /// Last.fm needs the user's own API key and secret.
    pub lastfm_keys: bool,
    /// Secrets are in the system keyring (else in a private file).
    pub keyring: bool,
    pub imported: i64,
    /// (from, pages done, pages in all, plays added)
    pub importing: Option<(Service, u32, u32, usize)>,
}

impl ScrobbleState {
    pub fn account(&self, s: Service) -> &Account {
        &self.accounts[s.ix()]
    }

    pub fn any_connected(&self) -> bool {
        self.accounts.iter().any(|a| a.user.is_some())
    }
}

pub enum Event {
    Lyrics { track_id: i64, lyrics: Option<Lyrics> },
    LyricsOffline { track_id: i64 },
    ArtistImage { artist_id: i64, hash: Option<String>, palette: Option<Palette> },
    ArtistBanner { artist_id: i64, file: PathBuf },
    Scrobbling(ScrobbleState),
    /// The fanart.tv key's state changed.
    Fanart(FanartStatus),
    /// Open this address in the browser (Last.fm or Libre.fm sign-in).
    OpenUrl(String),
    /// A short message for a toast.
    Message(String),
    /// Play counts changed (import): reload the library snapshot.
    PlaysChanged,
}

/// The fanart.tv key, for Settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FanartStatus {
    /// No key.
    #[default]
    None,
    /// A key is saved; not checked (artist pictures are off).
    Saved,
    Checking,
    /// fanart.tv takes the key: backgrounds are looked up.
    InUse,
    /// fanart.tv no longer takes the saved key.
    Refused,
    /// The key just pasted was refused and not saved; `kept`: the previous key stays in use.
    NewRefused { kept: bool },
    /// Saved, but fanart.tv could not be reached to check it (tried again later).
    Unchecked,
}

#[derive(Debug, Clone)]
pub enum LyricsState {
    Loading,
    Ready(Option<Lyrics>),
    Offline,
}

// ---------------------------------------------------------------------------- jobs

pub struct LyricsJob {
    pub track_id: i64,
    pub path: PathBuf,
    pub artist: String,
    pub title: String,
    pub album: String,
    pub duration: f64,
    pub online: bool,
    pub prefer_online_synced: bool,
    /// Ask LRCLIB even when it had nothing last time.
    pub retry: bool,
}

enum ImageJob {
    /// Wanted now (on screen).
    Artist(i64),
    /// Start or stop looking up pictures.
    Enabled(bool),
    /// The fanart.tv personal key (stored in the keyring).
    FanartKey(Option<String>),
    /// Look again for artists without pictures.
    RetryMissing,
}

pub enum ScrobbleJob {
    SetLastFmKeys { key: String, secret: String },
    /// Last.fm or Libre.fm: open the browser to allow access.
    Connect(Service),
    /// ListenBrainz: check the user token and keep it.
    SetToken(String),
    Disconnect(Service),
    /// To every connected service.
    NowPlaying(TrackInfo),
    /// Queued for every connected service.
    Scrobble(QueuedScrobble),
    /// Play counts from a Last.fm or Libre.fm history.
    Import(Service),
    RemoveImported,
}

// ---------------------------------------------------------------------------- UI side

pub struct Online {
    lyrics_tx: Sender<LyricsJob>,
    images_tx: Sender<ImageJob>,
    scrobble_tx: Sender<ScrobbleJob>,
    pub events: Receiver<Event>,
    /// Artist pictures by artist id.
    pub photos: RefCell<HashMap<i64, Art>>,
    /// Wide fanart.tv backgrounds by artist id.
    pub banners: RefCell<HashMap<i64, PathBuf>>,
    pub fanart: RefCell<FanartStatus>,
    /// Artists looked up (or asked for) already: never asked twice in a session.
    asked: RefCell<HashSet<i64>>,
    pub lyrics: RefCell<HashMap<i64, LyricsState>>,
    pub scrobbling: RefCell<ScrobbleState>,
    images_enabled: RefCell<bool>,
}

impl Online {
    pub fn start(lib: Arc<Library>, config_dir: PathBuf, images_enabled: bool) -> Online {
        let http = Arc::new(Http::new());
        let (ev_tx, events) = unbounded();
        let (lyrics_tx, lyrics_rx) = unbounded();
        let (images_tx, images_rx) = unbounded();
        let (scrobble_tx, scrobble_rx) = unbounded();

        let (l, h, e) = (lib.clone(), http.clone(), ev_tx.clone());
        spawn("vinile-lyrics", move || lyrics_worker(l, h, lyrics_rx, e));
        let (l, h, e, c) = (lib.clone(), http.clone(), ev_tx.clone(), config_dir.clone());
        spawn("vinile-artists", move || images_worker(l, h, images_rx, e, c, images_enabled));
        let (l, h, e, c) = (lib.clone(), http, ev_tx, config_dir);
        spawn("vinile-scrobble", move || Scrobbler::new(l, h, e, c).run(scrobble_rx));

        // Pictures already found.
        let mut photos = HashMap::new();
        let mut banners = HashMap::new();
        let mut asked = HashSet::new();
        let cutoff = now_ms() - RETRY_PICTURES_MS;
        if let Ok(c) = lib.reader() {
            for r in Library::artist_images(&c).unwrap_or_default() {
                if let Some(h) = &r.hash {
                    let pal = Palette { tint: crate::store::rgb(r.tint.clone()), accent: crate::store::rgb(r.accent.clone()) };
                    photos.insert(r.artist_id, Art::from_cache(pal, lib.art(), h));
                }
                if let Some(b) = r.banner.as_ref().filter(|b| !b.is_empty()) {
                    banners.insert(r.artist_id, banner_dir(&lib).join(b));
                }
                if r.hash.is_some() || r.fetched_at_ms > cutoff {
                    asked.insert(r.artist_id);
                }
            }
        }
        Online {
            lyrics_tx,
            images_tx,
            scrobble_tx,
            events,
            photos: RefCell::new(photos),
            banners: RefCell::new(banners),
            fanart: RefCell::new(FanartStatus::None),
            asked: RefCell::new(asked),
            lyrics: RefCell::new(HashMap::new()),
            scrobbling: RefCell::new(ScrobbleState::default()),
            images_enabled: RefCell::new(images_enabled),
        }
    }

    pub fn photo(&self, artist_id: i64) -> Option<Art> {
        self.photos.borrow().get(&artist_id).cloned()
    }

    /// An artist came into view: look up its picture soon (once per session).
    pub fn want_artist(&self, artist_id: i64) {
        if !*self.images_enabled.borrow() || self.photos.borrow().contains_key(&artist_id) {
            return;
        }
        if self.asked.borrow_mut().insert(artist_id) {
            let _ = self.images_tx.send(ImageJob::Artist(artist_id));
        }
    }

    pub fn set_images_enabled(&self, enabled: bool) {
        *self.images_enabled.borrow_mut() = enabled;
        let _ = self.images_tx.send(ImageJob::Enabled(enabled));
    }

    pub fn set_fanart_key(&self, key: Option<String>) {
        let _ = self.images_tx.send(ImageJob::FanartKey(key));
    }

    pub fn retry_missing_pictures(&self) {
        let photos = self.photos.borrow();
        self.asked.borrow_mut().retain(|id| photos.contains_key(id));
        let _ = self.images_tx.send(ImageJob::RetryMissing);
    }

    /// A picture was set or removed by hand.
    pub fn forget_artist(&self, artist_id: i64) {
        self.photos.borrow_mut().remove(&artist_id);
        self.asked.borrow_mut().remove(&artist_id);
    }

    pub fn request_lyrics(&self, job: LyricsJob) {
        let id = job.track_id;
        let busy = matches!(self.lyrics.borrow().get(&id), Some(LyricsState::Loading));
        if busy && !job.retry {
            return;
        }
        self.lyrics.borrow_mut().insert(id, LyricsState::Loading);
        let _ = self.lyrics_tx.send(job);
    }

    pub fn scrobbler(&self, job: ScrobbleJob) {
        let _ = self.scrobble_tx.send(job);
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        tracing::error!("could not start {name}: {e}");
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn banner_dir(lib: &Library) -> PathBuf {
    lib.paths().cache.join("artist-banners")
}

// ---------------------------------------------------------------------------- lyrics worker

fn lyrics_worker(lib: Arc<Library>, http: Arc<Http>, rx: Receiver<LyricsJob>, tx: Sender<Event>) {
    while let Ok(job) = rx.recv() {
        let id = job.track_id;
        // (A damaged file can trip the tag reader: that is this track's trouble only.)
        let ev = match contained(|| find_lyrics(&lib, &http, &job)) {
            Ok(lyrics) => Event::Lyrics { track_id: id, lyrics },
            Err(e) => {
                tracing::info!("lyrics for track {id}: {e:#}");
                Event::LyricsOffline { track_id: id }
            }
        };
        if tx.send(ev).is_err() {
            return;
        }
    }
}

fn to_lyrics(synced: Option<&str>, plain: Option<&str>, instrumental: bool, source: Source) -> Option<Lyrics> {
    if let Some(lines) = synced.and_then(parse_lrc) {
        return Some(Lyrics { body: Body::Synced(lines), source });
    }
    if let Some(p) = plain.filter(|p| !p.trim().is_empty()) {
        return Some(Lyrics { body: Body::Plain(p.trim().to_string()), source });
    }
    instrumental.then_some(Lyrics { body: Body::Instrumental, source })
}

/// Embedded lyrics first (timed ones always win); then the cache; then LRCLIB.
fn find_lyrics(lib: &Library, http: &Http, job: &LyricsJob) -> anyhow::Result<Option<Lyrics>> {
    let embedded = vinile_library::tags::read_lyrics(&job.path).map(|text| match parse_lrc(&text) {
        Some(lines) => Lyrics { body: Body::Synced(lines), source: Source::Embedded },
        None => Lyrics { body: Body::Plain(text.trim().to_string()), source: Source::Embedded },
    });
    let embedded_synced = matches!(embedded.as_ref().map(|l| &l.body), Some(Body::Synced(_)));
    if embedded_synced || (embedded.is_some() && !job.prefer_online_synced) {
        return Ok(embedded);
    }
    let conn = lib.reader()?;
    let cached = Library::cached_lyrics(&conn, job.track_id)?;
    let online = match cached {
        Some(c) if c.found => to_lyrics(c.synced.as_deref(), c.plain.as_deref(), c.instrumental, Source::Lrclib),
        Some(c) if !job.retry && now_ms() - c.fetched_at_ms < RETRY_LYRICS_MS => None,
        _ if !job.online => None,
        _ => {
            let found = lrclib::find(http, &job.artist, &job.title, &job.album, job.duration)?;
            let entry = match &found {
                Some(f) => CachedLyrics {
                    synced: f.synced_lyrics.clone().filter(|s| !s.trim().is_empty()),
                    plain: f.plain_lyrics.clone().filter(|s| !s.trim().is_empty()),
                    instrumental: f.instrumental,
                    found: true,
                    fetched_at_ms: 0,
                },
                None => CachedLyrics::default(),
            };
            lib.store_lyrics(job.track_id, &entry)?;
            to_lyrics(entry.synced.as_deref(), entry.plain.as_deref(), entry.instrumental, Source::Lrclib)
        }
    };
    // With "prefer online synced", embedded plain text still wins over online plain text.
    Ok(match (online, embedded) {
        (Some(o), _) if matches!(o.body, Body::Synced(_)) => Some(o),
        (_, Some(e)) => Some(e),
        (o, None) => o,
    })
}

// ---------------------------------------------------------------------------- pictures worker

fn images_worker(lib: Arc<Library>, http: Arc<Http>, rx: Receiver<ImageJob>, tx: Sender<Event>, config_dir: PathBuf, enabled: bool) {
    let mut enabled = enabled;
    let secrets = Secrets::new(config_dir);
    let mut wanted: VecDeque<i64> = VecDeque::new();
    let mut background: Option<Vec<vinile_library::online::ArtistToFetch>> = None;
    let mut done: HashSet<i64> = HashSet::new();
    // Let the start-up scan and the first page finish before the background pass.
    let background_from = Instant::now() + Duration::from_secs(20);

    // When the background pass has nothing left, look for new artists this often.
    const RELOAD_BACKGROUND: Duration = Duration::from_secs(3600);
    let mut background_done_at: Option<Instant> = None;

    // The fanart.tv key: checked before use (and before a pasted one is saved), so Settings can
    // say whether it works. Artists that already have a picture get their backgrounds in a pass
    // of their own.
    let mut fanart: Option<images::FanartKey> = None;
    let stored = secrets.get("fanart-key");
    // A key is in the keyring (working or not).
    let mut saved = stored.is_some();
    let mut status = if stored.is_some() { FanartStatus::Saved } else { FanartStatus::None };
    let _ = tx.send(Event::Fanart(status));
    let mut to_check: Option<(String, bool)> = stored.map(|k| (k, false));
    let mut check_after = Instant::now();
    let mut banners: VecDeque<(i64, String)> = VecDeque::new();
    let mut banner_pass = false;

    loop {
        // Collect what arrived; when there is nothing to do, sleep until there is (a job, the
        // start of the background pass, a key to check, or time to look for new artists).
        let now = Instant::now();
        if let Some(t) = background_done_at
            && now.duration_since(t) >= RELOAD_BACKGROUND
        {
            background = None;
            background_done_at = None;
        }
        let background_work = enabled && now >= background_from && background.as_ref().is_none_or(|b| !b.is_empty());
        let check_due = to_check.as_ref().is_some_and(|(_, new)| *new || (enabled && now >= check_after));
        let first = if !wanted.is_empty() || background_work || check_due || (enabled && (!banners.is_empty() || banner_pass)) {
            rx.try_recv().map_err(|_| RecvTimeoutError::Timeout)
        } else {
            let until = if !enabled {
                None
            } else if now < background_from {
                Some(background_from)
            } else {
                background_done_at.map(|t| t + RELOAD_BACKGROUND)
            };
            let until = match (until, to_check.is_some() && enabled) {
                (Some(t), true) => Some(t.min(check_after)),
                (None, true) => Some(check_after),
                (u, false) => u,
            };
            match until {
                Some(t) => rx.recv_timeout(t.saturating_duration_since(now).max(Duration::from_millis(10))),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            }
        };
        let mut jobs: Vec<ImageJob> = Vec::new();
        match first {
            Ok(j) => jobs.push(j),
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        jobs.extend(rx.try_iter());
        for j in jobs {
            match j {
                ImageJob::Artist(id) => {
                    if !done.contains(&id) && !wanted.contains(&id) {
                        wanted.push_back(id);
                    }
                }
                ImageJob::Enabled(e) => enabled = e,
                ImageJob::FanartKey(Some(k)) => to_check = Some((k, true)),
                ImageJob::FanartKey(None) => {
                    secrets.delete("fanart-key");
                    saved = false;
                    fanart = None;
                    to_check = None;
                    banners.clear();
                    banner_pass = false;
                    status = FanartStatus::None;
                    let _ = tx.send(Event::Fanart(status));
                }
                ImageJob::RetryMissing => {
                    background = None;
                    background_done_at = None;
                    done.clear();
                    let _ = lib.forget_banner_misses();
                    banner_pass = fanart.is_some();
                }
            }
        }

        // A key to check: a pasted one at once (even with pictures off: the person pasting it wants to know), the saved
        // one when pictures are on.
        if let Some((key, new)) = to_check.take_if(|(_, new)| *new || (enabled && Instant::now() >= check_after)) {
            let _ = tx.send(Event::Fanart(FanartStatus::Checking));
            status = match images::fanart_check(&http, &key) {
                Ok(Some(k)) => {
                    tracing::info!("fanart.tv key accepted (sent as {})", k.param);
                    if new {
                        match secrets.set("fanart-key", &key) {
                            Ok(()) => saved = true,
                            Err(e) => tracing::warn!("could not save the fanart.tv key: {e:#}"),
                        }
                        let _ = lib.forget_banner_misses();
                    }
                    fanart = Some(k);
                    banner_pass = true;
                    FanartStatus::InUse
                }
                Ok(None) if new => {
                    tracing::info!("fanart.tv refused the key pasted");
                    FanartStatus::NewRefused { kept: saved }
                }
                Ok(None) => {
                    tracing::info!("fanart.tv refuses the saved key");
                    fanart = None;
                    FanartStatus::Refused
                }
                Err(e) => {
                    tracing::info!("could not check the fanart.tv key: {e:#}");
                    if new {
                        match secrets.set("fanart-key", &key) {
                            Ok(()) => saved = true,
                            Err(e) => tracing::warn!("could not save the fanart.tv key: {e:#}"),
                        }
                    }
                    fanart = None;
                    to_check = Some((key, false));
                    check_after = Instant::now() + Duration::from_secs(600);
                    FanartStatus::Unchecked
                }
            };
            let _ = tx.send(Event::Fanart(status));
        }

        if !enabled {
            wanted.clear();
            continue;
        }
        if banner_pass && let Some(_) = &fanart {
            banner_pass = false;
            banners = lib.reader().ok().and_then(|c| Library::artists_without_banner(&c).ok()).unwrap_or_default().into();
            tracing::info!("fanart.tv: {} artists to look up for a background", banners.len());
        }
        // Artists on screen first, then backgrounds for artists that already have a picture,
        // then the slow pass for pictures.
        if wanted.is_empty()
            && let Some(key) = &fanart
            && let Some((id, mbid)) = banners.pop_front()
        {
            if let Err(e) = contained(|| {
                fetch_banner(&lib, &http, &tx, id, &mbid, key);
                Ok(())
            }) {
                tracing::warn!("background for artist {id}: {e}");
            }
            if banners.is_empty() {
                // Settings shows the new count.
                let _ = tx.send(Event::Fanart(status));
            }
            std::thread::sleep(BACKGROUND_GAP);
            continue;
        }
        let next = match wanted.pop_front() {
            Some(id) => Some((id, false)),
            None if Instant::now() >= background_from => {
                if background.is_none() {
                    let list = lib.reader().ok().and_then(|c| Library::artists_to_fetch(&c, RETRY_PICTURES_MS).ok()).unwrap_or_default();
                    tracing::info!("artist pictures: {} artists to look up in the background", list.len());
                    // Popped from the end: most tracks first.
                    background = Some(list.into_iter().rev().collect());
                }
                let next = background.as_mut().and_then(|b| b.pop()).map(|a| (a.artist_id, true));
                if background.as_ref().is_some_and(|b| b.is_empty()) && background_done_at.is_none() {
                    background_done_at = Some(Instant::now());
                }
                next
            }
            None => None,
        };
        let Some((id, slow)) = next else { continue };
        if !done.insert(id) {
            continue;
        }
        if let Err(e) = contained(|| {
            fetch_artist(&lib, &http, &tx, id, fanart.as_ref());
            Ok(())
        }) {
            tracing::warn!("picture for artist {id}: {e}");
        }
        if slow {
            std::thread::sleep(BACKGROUND_GAP);
        }
    }
}

fn fetch_artist(lib: &Library, http: &Http, tx: &Sender<Event>, id: i64, fanart: Option<&images::FanartKey>) {
    let Ok(conn) = lib.reader() else { return };
    let Ok((name, mbid)) = conn.query_row("SELECT name, mbid FROM artists WHERE id = ?1", [id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    }) else {
        return;
    };
    // A custom picture is never replaced.
    let custom: bool = conn
        .query_row("SELECT source = 'user' FROM artist_images WHERE artist_id = ?1", [id], |r| r.get(0))
        .unwrap_or(false);
    if custom {
        return;
    }
    match images::artist_picture(http, &name, mbid.as_deref()) {
        Ok(Some(img)) => {
            let hash = vinile_library::artwork::hash_bytes(&img.bytes);
            match lib.art().render(&hash, &img.bytes) {
                Ok(info) => {
                    let _ = lib.save_artist_image(id, Some((&info, img.source, &img.url)));
                    let palette = Palette { tint: info.palette.tint, accent: info.palette.accent };
                    let _ = tx.send(Event::ArtistImage { artist_id: id, hash: Some(hash), palette: Some(palette) });
                }
                Err(e) => tracing::warn!("picture for {name}: {e:#}"),
            }
        }
        Ok(None) => {
            let _ = lib.save_artist_image(id, None);
            let _ = tx.send(Event::ArtistImage { artist_id: id, hash: None, palette: None });
        }
        // Network trouble: nothing recorded, tried again in a later session.
        Err(e) => tracing::info!("picture for {name}: {e:#}"),
    }
    if let (Some(key), Some(mbid)) = (fanart, mbid.as_deref()) {
        fetch_banner(lib, http, tx, id, mbid, key);
    }
}

/// An artist's wide background from fanart.tv, or a note that there is none (asked again after
/// "Look again" or a new key).
fn fetch_banner(lib: &Library, http: &Http, tx: &Sender<Event>, id: i64, mbid: &str, key: &images::FanartKey) {
    match images::fanart_background(http, key, mbid).and_then(|u| u.map(|u| http.get_bytes(&u)).transpose()) {
        Ok(Some(bytes)) => match save_banner(lib, id, &bytes) {
            Ok(file) => {
                let _ = lib.set_artist_banner(id, file.file_name().and_then(|f| f.to_str()));
                let _ = tx.send(Event::ArtistBanner { artist_id: id, file });
            }
            Err(e) => tracing::warn!("background for artist {id}: {e:#}"),
        },
        Ok(None) => {
            let _ = lib.set_artist_banner(id, Some(""));
        }
        // Network trouble: asked again in a later pass.
        Err(e) => tracing::info!("background for artist {id}: {e:#}"),
    }
}

/// Wide backgrounds are stored at 1600 px wide (they are only ever a backdrop).
fn save_banner(lib: &Library, id: i64, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    let img = vinile_library::artwork::decode(bytes)?;
    // At most 1600 wide, the height following (no arithmetic to overflow on odd shapes).
    let img = if img.width() > 1600 { img.resize(1600, u32::MAX, image::imageops::FilterType::Lanczos3) } else { img };
    let dir = banner_dir(lib);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{id}.jpg"));
    crate::art::save_jpeg(&img.to_rgb8(), &file)?;
    Ok(file)
}

/// Largest picture file taken by hand (it is read whole).
const MAX_PICTURE: u64 = 100 << 20;

/// A picture chosen by hand: rendered like the fetched ones, marked so it is never replaced.
pub fn set_custom_picture(lib: &Library, artist_id: i64, path: &Path) -> anyhow::Result<(String, Palette)> {
    let m = std::fs::metadata(path)?;
    anyhow::ensure!(m.is_file() && m.len() <= MAX_PICTURE, "it is not a picture file Vinile can use");
    let bytes = std::fs::read(path)?;
    let hash = vinile_library::artwork::hash_bytes(&bytes);
    let info = lib.art().render(&hash, &bytes)?;
    lib.save_artist_image(artist_id, Some((&info, "user", "")))?;
    Ok((hash, Palette { tint: info.palette.tint, accent: info.palette.accent }))
}

// ---------------------------------------------------------------------------- scrobbling worker

struct Session {
    user: String,
    /// Last.fm/Libre.fm session key, or the ListenBrainz token.
    key: String,
}

struct Auth {
    service: Service,
    token: String,
    started: Instant,
    next_poll: Instant,
}

struct ImportRun {
    service: Service,
    user: String,
    page: u32,
    pages: u32,
    to: Option<i64>,
    index: HashMap<(String, String), (i64, Option<i64>)>,
    added: usize,
    batch: Vec<(i64, i64, Option<i64>)>,
}

struct Scrobbler {
    lib: Arc<Library>,
    http: Arc<Http>,
    tx: Sender<Event>,
    secrets: Secrets,
    keyring: bool,
    lastfm_creds: Option<Credentials>,
    sessions: [Option<Session>; 3],
    errors: [Option<String>; 3],
    auth: Option<Auth>,
    import: Option<ImportRun>,
    next_flush: [Instant; 3],
    backoff: [Duration; 3],
}

fn session_secret(s: Service) -> String {
    format!("{}-session", s.id())
}

/// Your Last.fm API key and secret, if saved.
fn lastfm_creds(secrets: &Secrets) -> Option<Credentials> {
    match (secrets.get("lastfm-key"), secrets.get("lastfm-secret")) {
        (Some(key), Some(secret)) => Some(Credentials { key, secret }),
        _ => None,
    }
}

impl Scrobbler {
    fn new(lib: Arc<Library>, http: Arc<Http>, tx: Sender<Event>, config_dir: PathBuf) -> Scrobbler {
        let secrets = Secrets::new(config_dir);
        let lastfm_creds = lastfm_creds(&secrets);
        let sessions = Service::ALL.map(|s| {
            secrets
                .get(&session_secret(s))
                .and_then(|v| serde_json::from_str::<(String, String)>(&v).ok())
                .map(|(user, key)| Session { user, key })
        });
        let start = Instant::now() + Duration::from_secs(10);
        Scrobbler {
            keyring: secrets.keyring_available(),
            lib,
            http,
            tx,
            secrets,
            lastfm_creds,
            sessions,
            errors: Default::default(),
            auth: None,
            import: None,
            next_flush: [start; 3],
            backoff: [Duration::from_secs(60); 3],
        }
    }

    fn creds(&self, s: Service) -> Option<Credentials> {
        match s {
            Service::LastFm => self.lastfm_creds.clone(),
            Service::LibreFm => Some(Credentials { key: LIBREFM_KEY.into(), secret: LIBREFM_SECRET.into() }),
            Service::ListenBrainz => None,
        }
    }

    fn publish(&self) {
        let mut st = ScrobbleState { lastfm_keys: self.lastfm_creds.is_some(), keyring: self.keyring, ..Default::default() };
        let conn = self.lib.reader().ok();
        for s in Service::ALL {
            let a = &mut st.accounts[s.ix()];
            a.user = self.sessions[s.ix()].as_ref().map(|x| x.user.clone());
            a.waiting_for_browser = self.auth.as_ref().is_some_and(|x| x.service == s);
            a.error = self.errors[s.ix()].clone();
            if let Some(c) = &conn {
                a.queued = Library::queued_scrobble_count(c, s.id()).unwrap_or(0);
            }
        }
        if let Some(c) = &conn {
            st.imported = Library::imported_play_count(c).unwrap_or(0);
        }
        st.importing = self.import.as_ref().map(|r| (r.service, r.page.saturating_sub(1), r.pages, r.added));
        let _ = self.tx.send(Event::Scrobbling(st));
    }

    fn message(&self, m: String) {
        let _ = self.tx.send(Event::Message(m));
    }

    fn connect(&mut self, s: Service, user: String, key: String) {
        let _ = self.secrets.set(&session_secret(s), &serde_json::to_string(&(&user, &key)).unwrap_or_default());
        self.message(format!("Connected to {} as {user}", s.name()));
        self.sessions[s.ix()] = Some(Session { user, key });
        self.errors[s.ix()] = None;
        self.next_flush[s.ix()] = Instant::now() + Duration::from_secs(2);
    }

    /// Forget the session (signed out, or no longer valid). Queued plays stay and are sent
    /// after connecting again.
    fn disconnect(&mut self, s: Service, error: Option<String>) {
        self.sessions[s.ix()] = None;
        self.secrets.delete(&session_secret(s));
        self.errors[s.ix()] = error;
        if self.auth.as_ref().is_some_and(|a| a.service == s) {
            self.auth = None;
        }
    }

    fn connected(&self) -> Vec<Service> {
        Service::ALL.into_iter().filter(|s| self.sessions[s.ix()].is_some()).collect()
    }

    fn run(mut self, rx: Receiver<ScrobbleJob>) {
        self.publish();
        loop {
            let busy = self.auth.is_some() || self.import.is_some();
            let next = self.next_flush.iter().min().copied().unwrap_or_else(Instant::now);
            let wait = if busy { Duration::from_millis(300) } else { next.saturating_duration_since(Instant::now()).max(Duration::from_millis(50)) };
            match rx.recv_timeout(wait) {
                Ok(job) => self.handle(job),
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.poll_auth();
            // One page of a history import per turn (other jobs are handled in between).
            if self.import.is_some() {
                self.import_page();
                continue;
            }
            for s in Service::ALL {
                if Instant::now() >= self.next_flush[s.ix()] {
                    self.flush(s);
                }
            }
        }
    }

    fn handle(&mut self, job: ScrobbleJob) {
        match job {
            ScrobbleJob::SetLastFmKeys { key, secret } => {
                let r = self.secrets.set("lastfm-key", &key).and_then(|_| self.secrets.set("lastfm-secret", &secret));
                self.lastfm_creds = Some(Credentials { key, secret });
                self.disconnect(Service::LastFm, r.err().map(|e| format!("Could not save the keys: {e:#}")));
                self.publish();
            }
            ScrobbleJob::Connect(s) => {
                self.errors[s.ix()] = None;
                match (self.creds(s), s.endpoint()) {
                    (Some(c), Some(at)) => match LastFm::new(&self.http, &c, at).get_token() {
                        Ok(token) => {
                            let _ = self.tx.send(Event::OpenUrl(LastFm::new(&self.http, &c, at).auth_url(&token)));
                            let now = Instant::now();
                            self.auth = Some(Auth { service: s, token, started: now, next_poll: now + Duration::from_secs(3) });
                        }
                        Err(e) => self.errors[s.ix()] = Some(e.to_string()),
                    },
                    _ => self.errors[s.ix()] = Some("Enter your API key and secret first".into()),
                }
                self.publish();
            }
            ScrobbleJob::SetToken(token) => {
                let s = Service::ListenBrainz;
                match ListenBrainz::new(&self.http, &token).validate() {
                    Ok(user) => self.connect(s, user, token),
                    Err(ServiceError::BadSession) => {
                        self.errors[s.ix()] = Some("That token was not accepted. Copy it again from your ListenBrainz settings.".into())
                    }
                    Err(e) => self.errors[s.ix()] = Some(e.to_string()),
                }
                self.publish();
            }
            ScrobbleJob::Disconnect(s) => {
                self.disconnect(s, None);
                self.publish();
            }
            ScrobbleJob::NowPlaying(t) => {
                for s in self.connected() {
                    if let Err(e) = self.now_playing(s, &t) {
                        tracing::info!("{} now playing: {e}", s.name());
                        if matches!(e, ServiceError::BadSession) {
                            self.disconnect(s, Some(e.to_string()));
                            self.publish();
                        }
                    }
                }
            }
            ScrobbleJob::Scrobble(q) => {
                let ids: Vec<&str> = self.connected().into_iter().map(Service::id).collect();
                if ids.is_empty() {
                    return;
                }
                if let Err(e) = self.lib.queue_scrobble(&q, &ids) {
                    tracing::warn!("could not queue a scrobble: {e:#}");
                }
                for s in self.connected() {
                    self.next_flush[s.ix()] = Instant::now() + Duration::from_secs(2);
                }
            }
            ScrobbleJob::Import(s) => {
                if let Some(sess) = &self.sessions[s.ix()]
                    && s.endpoint().is_some()
                {
                    let to = self.lib.reader().ok().and_then(|c| Library::first_own_play_ms(&c).ok().flatten()).map(|ms| ms / 1000);
                    self.errors[s.ix()] = None;
                    self.import = Some(ImportRun { service: s, user: sess.user.clone(), page: 1, pages: 1, to, index: track_index(&self.lib), added: 0, batch: Vec::new() });
                    self.publish();
                }
            }
            ScrobbleJob::RemoveImported => {
                match self.lib.remove_imported_plays() {
                    Ok(n) => {
                        self.message(format!("Removed {n} imported plays"));
                        let _ = self.tx.send(Event::PlaysChanged);
                    }
                    Err(e) => tracing::warn!("removing imported plays: {e:#}"),
                }
                self.publish();
            }
        }
    }

    fn now_playing(&self, s: Service, t: &TrackInfo) -> Result<(), ServiceError> {
        let Some(sess) = &self.sessions[s.ix()] else { return Ok(()) };
        match (self.creds(s), s.endpoint()) {
            (Some(c), Some(at)) => LastFm::new(&self.http, &c, at).update_now_playing(&sess.key, t),
            _ => ListenBrainz::new(&self.http, &sess.key).playing_now(t),
        }
    }

    /// Waiting for the user to approve in the browser: ask every 3 s, for 5 minutes.
    fn poll_auth(&mut self) {
        let Some(a) = &self.auth else { return };
        let s = a.service;
        if a.started.elapsed() > Duration::from_secs(300) {
            self.auth = None;
            self.errors[s.ix()] = Some("The sign-in was not approved in time. Try again.".into());
            self.publish();
            return;
        }
        if Instant::now() < a.next_poll {
            return;
        }
        let (Some(c), Some(at)) = (self.creds(s), s.endpoint()) else {
            self.auth = None;
            return;
        };
        let token = a.token.clone();
        match LastFm::new(&self.http, &c, at).get_session(&token) {
            Ok((user, key)) => {
                self.auth = None;
                self.connect(s, user, key);
                self.publish();
            }
            Err(ServiceError::NotAuthorized) => {
                if let Some(a) = self.auth.as_mut() {
                    a.next_poll = Instant::now() + Duration::from_secs(3);
                }
            }
            Err(e) => {
                self.auth = None;
                self.errors[s.ix()] = Some(e.to_string());
                self.publish();
            }
        }
    }

    /// Save the plays gathered so far, or keep them and say why not.
    fn save_imported(&self, run: &mut ImportRun) -> anyhow::Result<()> {
        run.added += self.lib.import_plays(&run.batch)?;
        run.batch.clear();
        Ok(())
    }

    fn import_page(&mut self) {
        let Some(mut run) = self.import.take() else { return };
        let s = run.service;
        let page = match (self.creds(s), s.endpoint(), &self.sessions[s.ix()]) {
            (Some(c), Some(at), Some(_)) => LastFm::new(&self.http, &c, at).recent_tracks(&run.user, run.page, run.to),
            _ => {
                self.publish();
                return;
            }
        };
        let went = match page {
            Ok((played, pages)) => {
                run.pages = pages.max(1);
                for p in played {
                    // Libre.fm may ignore `to`: plays Vinile counted itself are skipped here.
                    if run.to.is_some_and(|to| p.timestamp >= to) {
                        continue;
                    }
                    // (A time no clock could show is dropped.)
                    if let Some(&(track, dur)) = run.index.get(&(name_key(&p.artist), name_key(&p.title)))
                        && let Some(at) = p.timestamp.checked_mul(1000)
                    {
                        run.batch.push((track, at, dur));
                    }
                }
                let full = run.batch.len() >= 1000 || run.page >= run.pages;
                run.page += 1;
                if full { self.save_imported(&mut run) } else { Ok(()) }
            }
            // What came before it is kept.
            Err(e) => self.save_imported(&mut run).and(Err(e.into())),
        };
        match went {
            Ok(()) if run.page <= run.pages => self.import = Some(run),
            Ok(()) => {
                self.message(format!("Imported {} plays from {}", run.added, s.name()));
                let _ = self.tx.send(Event::PlaysChanged);
            }
            // Importing again adds what is missing (a play already here isn't added twice).
            Err(e) => {
                self.errors[s.ix()] = Some(format!("Import stopped: {e}"));
                self.message(format!("Import from {} stopped after {} plays: {e}", s.name(), run.added));
                let _ = self.tx.send(Event::PlaysChanged);
            }
        }
        self.publish();
    }

    /// Send up to 50 queued plays to one service.
    fn flush(&mut self, s: Service) {
        const KEY_REFUSED: &str = "Scrobbles are kept until the service accepts the API key again";
        let i = s.ix();
        self.next_flush[i] = Instant::now() + Duration::from_secs(300);
        let Some(sess) = &self.sessions[i] else { return };
        let Ok(conn) = self.lib.reader() else { return };
        let queued = Library::queued_scrobbles(&conn, s.id(), 50).unwrap_or_default();
        if queued.is_empty() {
            return;
        }
        let items: Vec<Scrobble> = queued
            .iter()
            .map(|q| Scrobble {
                track: TrackInfo {
                    artist: q.artist.clone(),
                    title: q.title.clone(),
                    album: q.album.clone(),
                    album_artist: q.album_artist.clone(),
                    duration_secs: q.duration_secs,
                    track_number: q.track_number,
                },
                timestamp: q.timestamp,
            })
            .collect();
        let ids: Vec<i64> = queued.iter().map(|q| q.id).collect();
        // The keyring may not have answered at start (locked, or busy): ask again before
        // giving up on Last.fm.
        if s == Service::LastFm && self.lastfm_creds.is_none() {
            self.lastfm_creds = lastfm_creds(&self.secrets);
            if self.lastfm_creds.is_some() {
                self.publish();
            }
        }
        let sent = match (s, self.creds(s), s.endpoint()) {
            (Service::ListenBrainz, _, _) => ListenBrainz::new(&self.http, &sess.key).listens(&items).map(|_| items.len()),
            (_, Some(c), Some(at)) => LastFm::new(&self.http, &c, at).scrobble(&sess.key, &items),
            // Signed in, but the API key and secret are gone: the plays wait for them (they
            // used to be sent to ListenBrainz's address instead).
            _ => Err(ServiceError::Key("the API key and secret are missing; enter them again in Settings → Online".into())),
        };
        match sent {
            Ok(accepted) => {
                tracing::info!("{}: scrobbled {accepted} of {}", s.name(), items.len());
                if self.errors[i].as_deref().is_some_and(|e| e.starts_with(KEY_REFUSED)) {
                    self.errors[i] = None;
                }
                let _ = self.lib.remove_scrobbles(&ids);
                self.backoff[i] = Duration::from_secs(60);
                // More waiting? Go on soon.
                if queued.len() == 50 {
                    self.next_flush[i] = Instant::now() + Duration::from_secs(2);
                }
            }
            Err(ServiceError::BadSession) => self.disconnect(s, Some(ServiceError::BadSession.to_string())),
            Err(ServiceError::Key(m)) => {
                // The key, not the plays: they wait (shown in Settings), tried again hourly.
                tracing::warn!("{}: key refused, scrobbles kept: {m}", s.name());
                self.errors[i] = Some(format!("{KEY_REFUSED}: {m}"));
                self.next_flush[i] = Instant::now() + Duration::from_secs(3600);
            }
            Err(ServiceError::Permanent(m)) => {
                // Kept for two more tries, then dropped (the service will never take them).
                tracing::warn!("{}: scrobbles refused: {m}", s.name());
                let _ = self.lib.bump_scrobble_attempts(&ids);
                let stale: Vec<i64> = queued.iter().filter(|q| q.attempts >= 2).map(|q| q.id).collect();
                let _ = self.lib.remove_scrobbles(&stale);
            }
            Err(e) => {
                tracing::info!("{}: scrobbling later: {e}", s.name());
                self.next_flush[i] = Instant::now() + self.backoff[i];
                self.backoff[i] = (self.backoff[i] * 2).min(Duration::from_secs(3600));
            }
        }
        self.publish();
    }
}

/// (artist, title) → (track id, duration ms), for every credited artist of every track.
fn track_index(lib: &Library) -> HashMap<(String, String), (i64, Option<i64>)> {
    let mut m = HashMap::new();
    let Ok(c) = lib.reader() else { return m };
    let Ok(mut q) = c.prepare(
        "SELECT t.id, t.title, t.artist_display, t.duration_ms, a.name
         FROM tracks t LEFT JOIN track_artists ta ON ta.track_id = t.id LEFT JOIN artists a ON a.id = ta.artist_id
         WHERE t.missing_since IS NULL",
    ) else {
        return m;
    };
    let rows = q.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<i64>>(3)?, r.get::<_, Option<String>>(4)?))
    });
    if let Ok(rows) = rows {
        // Also under the names without a romanization in brackets, which is how the services
        // list them ("夜に駆ける (Yoru ni Kakeru)" was scrobbled as "夜に駆ける").
        use vinile_online::scrobble::without_romanization as plain;
        for (id, title, display, dur, credited) in rows.flatten() {
            let titles = [name_key(&title), name_key(&plain(&title))];
            let artists = [Some(display), credited].into_iter().flatten().flat_map(|a| [name_key(&a), name_key(&plain(&a))]);
            for a in artists {
                for t in &titles {
                    m.entry((a.clone(), t.clone())).or_insert((id, dur));
                }
            }
        }
    }
    m
}
