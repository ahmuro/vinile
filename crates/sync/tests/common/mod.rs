//! A computer and a phone in temporary folders, joined by a connection that can break.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use vinile_library::edit::EntryRef;
use vinile_library::plays::{End, PlayEvent};
use vinile_library::{AppPaths, Library, Options};
use vinile_sync::computer::Outcome;
use vinile_sync::phone::{Heard, Synced};
use vinile_sync::{Computer, Halt, Identity, Phone, PhoneOptions, Progress, Selection};

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

/// A short sound file, different for every `seed`.
pub fn wav(path: &Path, seed: u32) {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    let data: Vec<u8> = (0..2_000)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect();
    let mut f = Vec::new();
    f.extend(b"RIFF");
    f.extend((36 + data.len() as u32).to_le_bytes());
    f.extend(b"WAVEfmt ");
    f.extend(16u32.to_le_bytes());
    f.extend([1u16, 1].map(u16::to_le_bytes).concat());
    f.extend([8_000u32, 16_000].map(u32::to_le_bytes).concat());
    f.extend([2u16, 16].map(u16::to_le_bytes).concat());
    f.extend(b"data");
    f.extend((data.len() as u32).to_le_bytes());
    f.extend(data);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, f).unwrap();
}

/// The connection: it breaks for good, both ways and everywhere, once `left` bytes went through.
pub struct Wire {
    s: UnixStream,
    left: Arc<AtomicI64>,
    /// After how many bytes each message and block ended.
    ends: Arc<Mutex<Vec<i64>>>,
}

impl Wire {
    fn broken(&self) -> io::Error {
        let _ = self.s.shutdown(std::net::Shutdown::Both);
        io::ErrorKind::ConnectionReset.into()
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left.load(Ordering::SeqCst) <= 0 {
            return Err(self.broken());
        }
        self.s.read(buf)
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let before = self.left.fetch_sub(buf.len() as i64, Ordering::SeqCst);
        if before < buf.len() as i64 {
            // What still fits gets through: a message cut in the middle.
            let _ = self.s.write_all(&buf[..before.max(0) as usize]);
            return Err(self.broken());
        }
        self.ends.lock().unwrap().push(before - buf.len() as i64);
        self.s.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The computer: the same one in every copy of a world.
pub fn me() -> Identity {
    Identity::from_secret(&"A".repeat(52)).unwrap()
}

pub const WHOLE: i64 = i64::MAX / 2;

pub struct World {
    pub tmp: tempfile::TempDir,
    pub lib: Arc<Library>,
    pub phone: Arc<Phone>,
    pub device: String,
    /// How far ahead the phone's clock is.
    pub skew: Arc<AtomicI64>,
    /// Bytes free on the phone.
    pub free: Arc<AtomicI64>,
    /// Bytes the last sync sent, and where its messages ended.
    pub sent: i64,
    pub ends: Vec<i64>,
    trashed: Arc<AtomicUsize>,
}

fn open_library(tmp: &Path) -> Arc<Library> {
    Library::open(&tmp.join("Music"), AppPaths::under(&tmp.join("computer")), Options::default()).unwrap().0
}

fn open_phone(tmp: &Path, skew: &Arc<AtomicI64>, free: &Arc<AtomicI64>, halt: Option<Halt>) -> Arc<Phone> {
    let (skew, free) = (skew.clone(), free.clone());
    let mut o = PhoneOptions::new(&tmp.join("phone"), &tmp.join("PhoneMusic"));
    o.clock = Box::new(move || now_ms() + skew.load(Ordering::SeqCst));
    o.free = Box::new(move |_| Some(free.load(Ordering::SeqCst) as u64));
    o.halt = halt;
    o.name = "Poco F5".into();
    o.patience.silence = std::time::Duration::from_millis(800);
    Arc::new(Phone::open(o).unwrap())
}

impl World {
    pub fn empty() -> World {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Music")).unwrap();
        std::fs::create_dir_all(tmp.path().join("trash")).unwrap();
        World::at(tmp)
    }

    fn at(tmp: tempfile::TempDir) -> World {
        let (skew, free) = (Arc::new(AtomicI64::new(0)), Arc::new(AtomicI64::new(1 << 40)));
        let lib = open_library(tmp.path());
        let phone = open_phone(tmp.path(), &skew, &free, None);
        let device = phone.id().to_string();
        World { tmp, lib, phone, device, skew, free, sent: 0, ends: Vec::new(), trashed: Arc::default() }
    }

    /// A computer with these songs, paired with a phone that has had everything once.
    pub fn with(songs: &[&str]) -> World {
        let mut w = World::empty();
        for (i, s) in songs.iter().enumerate() {
            wav(&w.song(s), i as u32 + 1);
        }
        w.lib.reconcile(false).unwrap();
        w.pair();
        w.sync_ok();
        w
    }

    pub fn pair(&self) {
        let c = self.computer(None);
        c.add_device(&self.device, "Poco").unwrap();
        self.phone.follow(&c.key(), "Desk").unwrap();
        c.select(&self.device, &Selection { everything: true, ..Default::default() }).unwrap();
    }

    /// The same, somewhere else, to do something else with.
    pub fn copy(&self) -> World {
        fn copy_dir(from: &Path, to: &Path) {
            std::fs::create_dir_all(to).unwrap();
            for e in std::fs::read_dir(from).unwrap().flatten() {
                let (src, dst) = (e.path(), to.join(e.file_name()));
                if e.file_type().unwrap().is_dir() {
                    copy_dir(&src, &dst);
                } else {
                    std::fs::copy(&src, &dst).unwrap();
                    let m = e.metadata().unwrap().modified().unwrap();
                    std::fs::File::options().append(true).open(&dst).unwrap().set_modified(m).unwrap();
                }
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        copy_dir(self.tmp.path(), tmp.path());
        let w = World::at(tmp);
        w.skew.store(self.skew.load(Ordering::SeqCst), Ordering::SeqCst);
        // A copied file is another file (its inode): the scan looks at each again.
        w.lib.reconcile(false).unwrap();
        w
    }

    /// Both are closed and opened again, as after a crash or a restart.
    pub fn restart(&mut self) {
        self.restart_phone(None);
        self.lib = open_library(self.tmp.path());
        self.lib.reconcile(false).unwrap();
    }

    pub fn restart_phone(&mut self, halt: Option<Halt>) {
        self.phone = open_phone(self.tmp.path(), &self.skew, &self.free, halt);
    }

    pub fn computer(&self, halt: Option<Halt>) -> Computer {
        let (dir, n) = (self.tmp.path().join("trash"), self.trashed.clone());
        let trash = move |p: &Path| {
            let name = format!("{}-{}", n.fetch_add(1, Ordering::SeqCst), p.file_name().unwrap().to_string_lossy());
            Ok(std::fs::rename(p, dir.join(name))?)
        };
        Computer::new(self.lib.clone(), me(), "Desk", Box::new(trash), halt)
    }

    pub fn trashed(&self) -> usize {
        std::fs::read_dir(self.tmp.path().join("trash")).unwrap().count()
    }

    /// A sync that breaks after `bytes`; `halt` stops the computer's side.
    pub fn sync_until(&mut self, bytes: i64, go_ahead: bool, halt: Option<Halt>) -> (anyhow::Result<Outcome>, anyhow::Result<Synced>) {
        let before = self.songs_on_computer();
        let left = Arc::new(AtomicI64::new(bytes));
        let ends: Arc<Mutex<Vec<i64>>> = Arc::default();
        let heard: Mutex<Option<anyhow::Result<Synced>>> = Mutex::new(None);
        let (phone, computer, device) = (&self.phone, self.computer(halt), &self.device);
        let out = std::thread::scope(|scope| {
            let connect = || {
                let (a, b) = UnixStream::pair()?;
                let theirs = Wire { s: b, left: left.clone(), ends: ends.clone() };
                let heard = &heard;
                scope.spawn(move || match phone.handle(theirs) {
                    Ok(Heard::Synced(s)) => *heard.lock().unwrap() = Some(Ok(s)),
                    Err(e) => drop(heard.lock().unwrap().get_or_insert(Err(e))),
                    Ok(_) => {}
                });
                Ok(Wire { s: a, left: left.clone(), ends: ends.clone() })
            };
            computer.sync(device, &connect, go_ahead.then_some(usize::MAX), &Progress::default())
        });
        self.sent = bytes - left.load(Ordering::SeqCst);
        self.ends = ends.lock().unwrap().iter().map(|e| bytes - e).collect();
        assert_eq!(self.songs_on_computer(), before, "a sync wrote something besides playlists in the music folder");
        (out, heard.into_inner().unwrap().unwrap_or_else(|| Err(anyhow::anyhow!("the phone heard nothing"))))
    }

    pub fn sync(&mut self) -> (anyhow::Result<Outcome>, anyhow::Result<Synced>) {
        self.sync_until(WHOLE, false, None)
    }

    pub fn sync_ok(&mut self) -> Outcome {
        let (c, p) = self.sync();
        let (c, p) = (c.unwrap(), p.unwrap());
        assert_eq!((c.held.is_some(), &c.files), (p.held, &p.files));
        c
    }

    // --- The computer.

    pub fn song(&self, path: &str) -> PathBuf {
        self.tmp.path().join("Music").join(path)
    }

    /// The files in its music folder that aren't playlists, with their content and date.
    pub fn songs_on_computer(&self) -> BTreeMap<String, (Vec<u8>, SystemTime)> {
        let mut out = BTreeMap::new();
        files_under(&self.tmp.path().join("Music"), "", &mut |name, path| {
            if !name.ends_with(".m3u8") {
                out.insert(name, (std::fs::read(path).unwrap(), path.metadata().unwrap().modified().unwrap()));
            }
        });
        out
    }

    /// Something changed in its music folder; the library sees it.
    pub fn scan(&self) {
        self.lib.reconcile(false).unwrap();
    }

    pub fn c(&self) -> Connection {
        self.lib.reader().unwrap()
    }

    // --- The phone.

    pub fn p(&self) -> Connection {
        self.phone.library().unwrap().reader().unwrap()
    }

    pub fn songs_on_phone(&self) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        files_under(&self.tmp.path().join("PhoneMusic"), "", &mut |name, path| {
            out.insert(name, std::fs::read(path).unwrap());
        });
        out
    }

    /// The phone has the computer's library, and the songs in it.
    pub fn assert_same(&self) {
        let (c, p) = (self.c(), self.p());
        for (table, order) in TABLES {
            assert_eq!(rows(&p, table, order), rows(&c, table, order), "{table}: the phone's, then the computer's");
        }
        let want: BTreeMap<String, Vec<u8>> = {
            let mut q = c.prepare("SELECT path FROM tracks WHERE missing_since IS NULL").unwrap();
            let paths: Vec<String> = q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            paths.into_iter().map(|p| (p.clone(), std::fs::read(self.song(&p)).unwrap())).collect()
        };
        let have = self.songs_on_phone();
        assert_eq!(have.keys().collect::<Vec<_>>(), want.keys().collect::<Vec<_>>());
        assert!(have == want, "a song's content differs");
    }
}

const TABLES: [(&str, &str); 15] = [
    ("tracks", "id"),
    ("albums", "id"),
    ("artists", "id"),
    ("genres", "id"),
    ("track_artists", "track_id, position"),
    ("artwork", "hash"),
    ("playlists", "id"),
    ("playlist_entries", "playlist_id, position"),
    ("play_events", "id"),
    ("likes", "track_id"),
    ("state_changes", "what, track_id, item"),
    ("mood_exclusions", "track_id, mood"),
    ("lyrics_offsets", "track_id"),
    ("resume", "context"),
    ("mixes", "id"),
];

pub fn rows(c: &Connection, table: &str, order: &str) -> Vec<String> {
    let mut q = c.prepare(&format!("SELECT * FROM {table} ORDER BY {order}")).unwrap();
    let n = q.column_count();
    q.query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join(" "))).unwrap().map(Result::unwrap).collect()
}

pub fn files_under(dir: &Path, prefix: &str, f: &mut impl FnMut(String, &Path)) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let name = format!("{prefix}{}", e.file_name().to_string_lossy());
        if e.file_type().unwrap().is_dir() {
            files_under(&e.path(), &format!("{name}/"), f);
        } else {
            f(name, &e.path());
        }
    }
}

pub fn track(c: &Connection, path: &str) -> i64 {
    c.query_row("SELECT id FROM tracks WHERE path = ?1", [path], |r| r.get(0)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

pub fn playlist(c: &Connection, title: &str) -> Option<i64> {
    c.query_row("SELECT id FROM playlists WHERE title = ?1", [title], |r| r.get(0)).ok()
}

/// What a playlist holds, as "a b c" (file names without ".wav").
pub fn list(c: &Connection, title: &str) -> String {
    let mut q = c.prepare("SELECT e.location FROM playlist_entries e JOIN playlists p ON p.id = e.playlist_id WHERE p.title = ?1 ORDER BY e.position").unwrap();
    let v: Vec<String> = q.query_map([title], |r| r.get::<_, String>(0)).unwrap().map(|l| l.unwrap().trim_end_matches(".wav").to_string()).collect();
    v.join(" ")
}

pub fn titles(c: &Connection) -> Vec<String> {
    let mut q = c.prepare("SELECT title FROM playlists ORDER BY title").unwrap();
    q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

pub fn count(c: &Connection, table: &str) -> i64 {
    c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}

/// The entry of a playlist at `position`.
pub fn entry(c: &Connection, playlist: i64, position: usize) -> EntryRef {
    let location = c
        .query_row("SELECT location FROM playlist_entries WHERE playlist_id = ?1 AND position = ?2", [playlist, position as i64], |r| r.get(0))
        .unwrap();
    EntryRef { position, location }
}

pub fn play(track: i64, at: i64) -> PlayEvent {
    PlayEvent { track_id: track, started_at_ms: at, ms_played: 200_000, duration_ms: Some(240_000), context: None, end: End::Finished }
}

/// A crash the `nth` time the work gets to `at`: nothing goes on after it, on any connection.
pub fn halt(at: &'static str, nth: usize) -> Halt {
    let seen = AtomicUsize::new(0);
    Box::new(move |step| {
        let times = if step == at { seen.fetch_add(1, Ordering::SeqCst) + 1 } else { seen.load(Ordering::SeqCst) };
        times >= nth
    })
}

/// What a library says, in words that don't depend on ids and dates.
pub fn says(c: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for sql in [
        "SELECT 'play ' || t.path || ' ' || e.ms_played || ' ' || e.counted FROM play_events e JOIN tracks t ON t.id = track_id ORDER BY 1",
        "SELECT 'like ' || t.path FROM likes JOIN tracks t ON t.id = track_id ORDER BY 1",
        "SELECT 'not ' || mood || ' ' || t.path FROM mood_exclusions JOIN tracks t ON t.id = track_id ORDER BY 1",
        "SELECT 'lyrics ' || t.path || ' ' || offset_ms FROM lyrics_offsets JOIN tracks t ON t.id = track_id ORDER BY 1",
        "SELECT 'left ' || ifnull(p.title, context) || ' at ' || t.path || ' ' || position_ms FROM resume JOIN tracks t ON t.id = track_id
             LEFT JOIN playlists p ON context = 'playlist:' || p.id ORDER BY 1",
    ] {
        let mut q = c.prepare(sql).unwrap();
        out.extend(q.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap));
    }
    out.extend(titles(c).into_iter().map(|t| format!("playlist {t}: {}", list(c, &t))));
    out
}

/// Run `f` for each of these, on every core, and give back what it says. Each core gets a process
/// of its own, which runs the test `name` again for its part: threads of one process wait for
/// each other's memory most of the time.
pub fn in_parallel<T>(name: &str, all: &[T], f: impl Fn(&T) -> Option<String>) -> Vec<String> {
    in_parts(name, 1, all, f)
}

/// The same with so many parts for each core, for what mostly waits.
pub fn in_parts<T>(name: &str, each: usize, all: &[T], f: impl Fn(&T) -> Option<String>) -> Vec<String> {
    const PART: &str = "VINILE_TEST_PART";
    if let Ok(part) = std::env::var(PART) {
        let (i, n) = part.split_once('/').unwrap();
        let said: Vec<String> = all.iter().skip(i.parse().unwrap()).step_by(n.parse().unwrap()).filter_map(f).collect();
        // (A line of its own: the test runner writes on this one.)
        println!("\n{}", said.iter().map(|s| format!("said {s:?}\n")).collect::<String>());
        println!("part done");
        return Vec::new();
    }
    let n = std::thread::available_parallelism().map_or(4, |n| n.get() * each).min(all.len());
    let parts: Vec<_> = (0..n)
        .map(|i| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--exact", "--nocapture"])
                .env(PART, format!("{i}/{n}"))
                .env("RAYON_NUM_THREADS", "2")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let (mut said, mut failed) = (Vec::new(), Vec::new());
    for p in parts {
        let out = p.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || !text.contains("part done") {
            failed.push(format!("{text}\n{}", String::from_utf8_lossy(&out.stderr)));
        }
        said.extend(text.lines().filter_map(|l| l.strip_prefix("said ")).map(|l| l.trim_matches('"').to_string()));
    }
    assert!(failed.is_empty(), "{} of {n} parts failed\n{}", failed.len(), failed.join("\n"));
    said
}

/// Whether this is such a part, which leaves the summing up to the whole.
pub fn is_part() -> bool {
    std::env::var("VINILE_TEST_PART").is_ok()
}
