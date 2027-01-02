//! Pairing and syncing over real connections, with someone in between who cuts, stalls, changes
//! and writes down what passes, and with strangers at the door.

mod common;

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use vinile_sync::listen::Announcement;
use vinile_sync::pair::{Invitation, Pairing};
use vinile_sync::progress::{Came, Stage, Stopped};
use vinile_sync::secure::{HungUp, NotPaired, Unreachable};
use vinile_sync::{Computer, Event, Identity, Listener, Patience, Progress, Selection};

const LOCAL: &str = "127.0.0.1:0";

fn quick() -> Patience {
    Patience { connect: Duration::from_millis(500), greet: Duration::from_millis(800), silence: Duration::from_millis(800), code: Duration::from_secs(60) }
}

/// What the network does to what passes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Trouble {
    None,
    /// One connection breaks after this many bytes, and then all is well.
    Cut(i64),
    /// Nothing gets through any more after this many.
    Gone(i64),
    /// Nothing moves any more, and nobody hangs up.
    Stall(i64),
    /// One bit is another one.
    Flip(i64),
    /// Songs are slow on all connections but the first: this long for each 16 KB.
    Slow(u64),
    /// On all of them.
    SlowAll(u64),
}

struct Net {
    to: SocketAddr,
    trouble: Mutex<Trouble>,
    passed: AtomicI64,
    connections: AtomicUsize,
    seen: Mutex<Vec<u8>>,
    over: AtomicBool,
}

/// Stands between the computer and the phone.
struct Between {
    at: SocketAddr,
    net: Arc<Net>,
}

impl Between {
    fn new(to: SocketAddr, trouble: Trouble) -> Between {
        let door = TcpListener::bind(LOCAL).unwrap();
        let at = door.local_addr().unwrap();
        let net = Arc::new(Net {
            to,
            trouble: Mutex::new(trouble),
            passed: AtomicI64::new(0),
            connections: AtomicUsize::new(0),
            seen: Mutex::default(),
            over: AtomicBool::new(false),
        });
        let n = net.clone();
        std::thread::spawn(move || {
            for a in door.incoming() {
                if n.over.load(Ordering::SeqCst) {
                    return;
                }
                let gone = matches!(*n.trouble.lock().unwrap(), Trouble::Gone(at) if n.passed.load(Ordering::SeqCst) >= at);
                let (Ok(a), false) = (a, gone) else { continue };
                let Ok(b) = TcpStream::connect(n.to) else { continue };
                let first = n.connections.fetch_add(1, Ordering::SeqCst) == 0;
                for (from, to) in [(a.try_clone().unwrap(), b.try_clone().unwrap()), (b, a)] {
                    let n = n.clone();
                    std::thread::spawn(move || n.pass(from, to, first));
                }
            }
        });
        Between { at, net }
    }

    fn becomes(&self, t: Trouble) {
        self.net.passed.store(0, Ordering::SeqCst);
        *self.net.trouble.lock().unwrap() = t;
    }

    fn passed(&self) -> i64 {
        self.net.passed.load(Ordering::SeqCst)
    }
}

impl Drop for Between {
    fn drop(&mut self) {
        self.net.over.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.at);
    }
}

impl Net {
    fn pass(&self, mut from: TcpStream, mut to: TcpStream, first: bool) {
        let mut buf = [0; 16 * 1024];
        loop {
            let n = match from.read(&mut buf) {
                Ok(n) if n > 0 => n,
                _ => break,
            };
            let before = self.passed.fetch_add(n as i64, Ordering::SeqCst);
            let after = before + n as i64;
            let mut keep = n;
            let trouble = *self.trouble.lock().unwrap();
            match trouble {
                Trouble::Cut(at) | Trouble::Gone(at) if after > at => keep = (at - before).clamp(0, n as i64) as usize,
                Trouble::Flip(at) if (before..after).contains(&at) => buf[(at - before) as usize] ^= 1,
                Trouble::SlowAll(ms) if n > 4_096 => std::thread::sleep(Duration::from_millis(ms)),
                Trouble::Slow(ms) if !first && n > 4_096 => std::thread::sleep(Duration::from_millis(ms)),
                Trouble::Stall(at) if after > at => {
                    while !self.over.load(Ordering::SeqCst) && *self.trouble.lock().unwrap() == trouble {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    break;
                }
                _ => {}
            }
            if to.write_all(&buf[..keep]).is_err() {
                break;
            }
            self.seen.lock().unwrap().extend(&buf[..keep]);
            if keep < n {
                if let Trouble::Cut(_) = trouble {
                    *self.trouble.lock().unwrap() = Trouble::None;
                }
                let _ = from.shutdown(Shutdown::Both);
                let _ = to.shutdown(Shutdown::Both);
                return;
            }
        }
        // One side is done talking: the other hears that, and may still answer.
        let _ = to.shutdown(Shutdown::Write);
    }
}

/// A computer and a phone that listens, not paired yet.
struct Two {
    w: World,
    computer: Computer,
    door: Listener,
    events: Arc<Mutex<Vec<Event>>>,
}

fn listen(w: &World) -> (Listener, Arc<Mutex<Vec<Event>>>) {
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let e = events.clone();
    (Listener::open(w.phone.clone(), LOCAL.parse().unwrap(), quick(), move |x| e.lock().unwrap().push(x)).unwrap(), events)
}

fn with_songs(songs: &[&str]) -> Two {
    let w = World::empty();
    for (i, s) in songs.iter().enumerate() {
        wav(&w.song(s), i as u32 + 1);
    }
    w.scan();
    Two::new(w)
}

impl Two {
    fn new(w: World) -> Two {
        let mut computer = w.computer(None);
        computer.patience = quick();
        let (door, events) = listen(&w);
        Two { w, computer, door, events }
    }

    fn at(&self) -> SocketAddr {
        self.door.address()
    }

    /// The phone scans a new code.
    fn code(&self) -> Pairing {
        let p = self.computer.invite().unwrap();
        self.door.pair(Invitation::read(&p.invitation.text()).unwrap());
        p
    }

    fn paired(self) -> Two {
        let p = self.computer.pair(&mut self.code(), self.at()).unwrap();
        self.computer.select(&p.id, &Selection { everything: true, ..Default::default() }).unwrap();
        self
    }

    fn sync(&self, at: SocketAddr) -> anyhow::Result<vinile_sync::Outcome> {
        let before = self.w.songs_on_computer();
        // (Only there: not where the phone was before.)
        self.w.lib.in_transaction(|tx| Ok(tx.execute("UPDATE devices SET address = ''", []).map(drop)?)).unwrap();
        let out = self.computer.sync_at(&self.w.device, &[at], None, &Progress::default());
        assert_eq!(self.w.songs_on_computer(), before);
        out
    }

    fn sync_ok(&self) -> vinile_sync::Outcome {
        let out = self.sync(self.at()).unwrap();
        self.settle();
        self.w.assert_same();
        out
    }

    /// The phone's side of the last connection has ended too.
    fn settle(&self) {
        let until = Instant::now() + Duration::from_secs(5);
        while self.door.open_connections() > 0 {
            assert!(Instant::now() < until, "a connection stays open");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut self.events.lock().unwrap())
    }
}

#[test]
fn a_code_is_scanned_and_the_songs_arrive() {
    let t = with_songs(&["a.wav", "Artist/b.wav", "Artist/c.wav", "d.wav"]);
    assert_eq!(t.door.announcement(), None, "nothing to say yet");
    let mut p = t.code();
    let said = t.door.announcement().unwrap();
    assert_eq!((said.id, said.port), (p.invitation.id(), t.at().port()));
    let phone = t.computer.pair(&mut p, t.at()).unwrap();
    assert_eq!((phone.id.as_str(), phone.name.as_str()), (t.w.phone.id(), "Poco F5"));
    t.settle();
    assert_eq!(t.take_events(), [Event::Announce, Event::Paired("Desk".into()), Event::Announce]);
    assert_eq!(t.w.phone.computer().unwrap(), Some((t.computer.key(), "Desk".into())));
    assert_eq!(t.door.announcement().unwrap().id, phone.id);
    let known = t.computer.devices().unwrap();
    assert_eq!((known.len(), known[0].address, known[0].synced_at), (1, Some(t.at()), None));

    // It is found again where it was.
    t.computer.select(&phone.id, &Selection { everything: true, ..Default::default() }).unwrap();
    let out = t.computer.sync_at(&phone.id, &[], None, &Progress::default()).unwrap();
    assert_eq!(out.files.copied, 4);
    t.settle();
    t.w.assert_same();
    let events = t.take_events();
    assert!(matches!(&events[..], [Event::SyncStarted, Event::Synced(Ok(s))] if s.files == out.files), "{events:?}");
    assert!(t.computer.devices().unwrap()[0].synced_at.is_some());

    // The phone asks for a sync by announcing another number.
    let before = t.door.announcement().unwrap();
    let opened = before.want;
    t.door.want_sync(true);
    assert_eq!(t.door.announcement(), Some(Announcement { want: before.want + 1, by_hand: true, ..before }));

    // After a restart too: both keep who they are.
    let Two { mut w, computer, door, .. } = t;
    drop((computer, door));
    w.restart();
    let t = Two::new(w);
    assert_eq!(t.w.phone.id(), phone.id);
    assert!(t.door.announcement().unwrap().want > opened, "opening its app asks for one too");
    t.w.phone.record_play(&play(track(&t.w.p(), "a.wav"), 5)).unwrap();
    assert!(t.sync_ok().changes);
}

#[test]
fn what_a_sync_did_is_told_and_kept() {
    let t = with_songs(&["a.wav", "b.wav", "c.wav"]).paired();
    let size = |s: &str| t.w.song(s).metadata().unwrap().len();
    let all = size("a.wav") + size("b.wav") + size("c.wav");
    let device = || t.computer.devices().unwrap().remove(0);
    let free = 50_000_000_000;
    t.w.free.store(free as i64, Ordering::SeqCst);
    assert_eq!((device().last, device().room), (None, Some(1 << 40)), "the room was told when they were paired");
    let sync = |agreed| {
        let p = Progress::default();
        let out = t.computer.sync_at(&t.w.device, &[t.at()], agreed, &p).unwrap();
        t.settle();
        (out, p.now())
    };
    let (_, now) = sync(None);
    assert_eq!((now.stage, now.songs, now.of_songs, now.bytes, now.of_bytes), (Stage::Copying, 3, 3, all, all));
    let chosen = t.computer.selection(&t.w.device).unwrap().size(&t.w.c()).unwrap();
    assert_eq!(chosen, (3, all));
    let there = t.w.phone.last().unwrap().unwrap();
    assert_eq!((there.files.copied, there.went, there.held), (3, Came::default(), false));
    assert_eq!((t.w.phone.stored().unwrap(), t.w.phone.copying()), ((3, all), None));

    let (a, b) = (track(&t.w.p(), "a.wav"), track(&t.w.p(), "b.wav"));
    let p = &t.w.phone;
    p.record_play(&play(a, 5)).unwrap();
    p.record_play(&play(b, 6)).unwrap();
    p.set_like(a, true).unwrap();
    p.create_playlist("Mine", &[a]).unwrap();
    p.set_lyrics_offset(b, 200).unwrap();
    let (_, now) = sync(None);
    let came = Came { plays: 2, likes: 1, playlists: 1, others: 1 };
    assert_eq!((now.came, now.of_songs), (came, 0));
    let d = device();
    assert_eq!(d.room, Some(free + all), "what the songs take is room for songs too");
    let last = d.last.unwrap();
    assert_eq!((last.came, last.files.copied, last.held, last.broke), (came, 0, None, None));
    assert_eq!(p.last().unwrap().unwrap().went, came, "the phone knows what it gave");
    assert_eq!(sync(None).1.came, Came::default(), "each is counted once");

    // Many songs go. The user says yes to what they were shown, not to more.
    for i in 0..30 {
        wav(&t.w.song(&format!("x/{i:02}.wav")), 100 + i);
    }
    t.w.scan();
    sync(None);
    let gone = |from: u32, to: u32| {
        (from..to).for_each(|i| std::fs::remove_file(t.w.song(&format!("x/{i:02}.wav"))).unwrap());
        t.w.scan();
    };
    gone(0, 22);
    assert_eq!(t.computer.held(&t.w.device).unwrap().unwrap().songs, 22);
    let missing = t.computer.missing(&t.w.device).unwrap();
    assert_eq!((missing.len(), missing[21].path.as_str(), missing[21].title.as_str()), (22, "x/21.wav", "21"));
    assert_eq!(sync(None).0.held.unwrap().songs, 22);
    assert_eq!(device().last.unwrap().held.unwrap().songs, 22);
    gone(22, 24);
    assert_eq!(sync(Some(22)).0.held.unwrap().songs, 24, "asked again");
    assert!(t.w.phone.last().unwrap().unwrap().held);
    assert_eq!(t.w.songs_on_phone().len(), 33);
    let (out, _) = sync(Some(24));
    assert_eq!((out.held, out.files.removed, t.w.songs_on_phone().len()), (None, 24, 9));
    assert!(t.computer.held(&t.w.device).unwrap().is_none() && t.computer.missing(&t.w.device).unwrap().is_empty());
}

#[test]
fn a_sync_can_be_stopped() {
    let names: Vec<String> = (0..20).map(|i| format!("{i:02}.wav")).collect();
    let t = with_songs(&names.iter().map(String::as_str).collect::<Vec<_>>()).paired();
    for s in &names {
        let mut more = std::fs::read(t.w.song(s)).unwrap();
        more.resize(400_000, 7);
        std::fs::write(t.w.song(s), more).unwrap();
    }
    t.w.scan();
    // While it copies, and while the network says nothing at all.
    for (i, trouble) in [Trouble::SlowAll(8), Trouble::Stall(2_000_000)].into_iter().enumerate() {
        let net = Between::new(t.at(), trouble);
        let here = t.w.songs_on_phone().len();
        let p = Progress::default();
        let (out, took) = std::thread::scope(|s| {
            let syncing = s.spawn(|| t.computer.sync_at(&t.w.device, &[net.at], None, &p));
            let until = Instant::now() + Duration::from_secs(5);
            let there = || t.w.phone.copying().unwrap_or_default();
            while p.now().songs < 2 || there().songs <= here || (i == 1 && net.passed() < 2_000_000) {
                assert!(Instant::now() < until, "{trouble:?}: {:?}", p.now());
                std::thread::sleep(Duration::from_millis(5));
            }
            let now = there();
            assert!(now.of_songs == 20 && now.new + here == 20 && now.bytes < now.of_bytes, "{now:?}, {here} before");
            let started = Instant::now();
            p.stop();
            (syncing.join().unwrap(), started.elapsed())
        });
        assert!(out.unwrap_err().is::<Stopped>(), "{trouble:?}");
        assert!(took < Duration::from_millis(700), "{trouble:?}: {took:?}");
        let now = p.now();
        assert!(now.songs < 20 && now.bytes < now.of_bytes, "{now:?}");
        let last = t.computer.devices().unwrap()[0].last.clone().unwrap();
        assert!(last.broke.unwrap().contains("stopped") && last.files.copied == now.songs);
        net.becomes(Trouble::None);
        drop(net);
        t.settle();
        let events = t.take_events();
        // It was told why. Where nothing got through, all it can tell is that it was cut off,
        // unless the network came back just in time for the last words.
        let Some(Event::Synced(Err(b))) = events.last() else { panic!("{events:?}") };
        let told = b.why.contains("stopped on the computer");
        assert!(told != b.lost && (told || i == 1), "{events:?}");
        assert!((1..20).contains(&t.w.songs_on_phone().len()));
    }
    // While the two say who they are: nobody answers there.
    let (quiet, p) = (TcpListener::bind(LOCAL).unwrap(), Progress::default());
    let took = std::thread::scope(|s| {
        let syncing = s.spawn(|| t.computer.sync_at(&t.w.device, &[quiet.local_addr().unwrap()], None, &p));
        let _open = quiet.accept().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        p.stop();
        assert!(syncing.join().unwrap().unwrap_err().is::<Stopped>());
        started.elapsed()
    });
    assert!(took < Duration::from_millis(500), "{took:?}");
    // Stopped before it began.
    let p = Progress::default();
    p.stop();
    assert!(t.computer.sync_at(&t.w.device, &[t.at()], None, &p).unwrap_err().is::<Stopped>());
    // It goes on from there.
    let here = t.w.songs_on_phone().len();
    assert_eq!(t.sync_ok().files.copied, 20 - here);
    // The phone tells of all that came since a sync last went through.
    let told = t.w.phone.last().unwrap().unwrap().files;
    assert_eq!((told.copied, told.bytes), (20, 20 * 400_000), "{here} before");
}

#[test]
fn nobody_in_between_can_read_it() {
    let t = with_songs(&["Secret Artist/Secret Song.wav", "b.wav"]);
    t.w.lib.create_playlist("Secret list", &[track(&t.w.c(), "b.wav")]).unwrap();
    let net = Between::new(t.at(), Trouble::None);
    let mut p = t.code();
    let phone = t.computer.pair(&mut p, net.at).unwrap();
    t.computer.select(&phone.id, &Selection { everything: true, ..Default::default() }).unwrap();
    assert_eq!(t.sync(net.at).unwrap().files.copied, 2);
    t.settle();
    t.w.assert_same();
    assert!(net.net.connections.load(Ordering::SeqCst) >= 3);
    let seen = net.net.seen.lock().unwrap();
    assert!(seen.len() > 100_000);
    let song = std::fs::read(t.w.song("b.wav")).unwrap();
    let (code, key) = (p.invitation.text(), t.computer.key().to_string());
    let words = ["Secret", "Hello", "Paired", "Desk", "Poco", "protocol", "SQLite", "RIFF", &phone.id, &code[7..], &key];
    for w in words.iter().map(|w| w.as_bytes()).chain([&song[100..200]]) {
        assert!(!seen.windows(w.len()).any(|s| s == w), "{}", String::from_utf8_lossy(w));
    }
}

#[test]
fn strangers_hear_nothing() {
    let t = with_songs(&["a.wav"]).paired();
    t.sync_ok();
    t.take_events();
    // Another computer, which knows the phone's key and address.
    let other = World::empty();
    let mut stranger = Computer::new(other.lib.clone(), Identity::new().unwrap(), "Desk", Box::new(|_| Ok(())), None);
    stranger.patience = quick();
    stranger.add_device(t.w.phone.id(), "x").unwrap();
    let e = stranger.sync_at(t.w.phone.id(), &[t.at()], Some(usize::MAX), &Progress::default()).unwrap_err();
    assert!(format!("{e:#}").contains("pair them again"), "{e:#}");
    // Another phone where this one was. The computer says nothing to it.
    let thief = with_songs(&["x.wav"]).paired();
    let net = Between::new(thief.at(), Trouble::None);
    let e = t.sync(net.at).unwrap_err();
    assert!(matches!(e.downcast_ref(), Some(NotPaired::Other)), "{e:#}");
    assert!(net.passed() < 3_000);
    // Nobody at all.
    let gone = TcpListener::bind(LOCAL).unwrap().local_addr().unwrap();
    assert!(t.sync(gone).unwrap_err().is::<Unreachable>());
    // Noise, and a web browser.
    for noise in [&b"GET / HTTP/1.1\r\n\r\n"[..], &[0; 5_000], &[0x16, 3, 1, 255, 255, 1, 2, 3], b""] {
        let mut s = TcpStream::connect(t.at()).unwrap();
        s.write_all(noise).unwrap();
        s.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        let _ = s.read_to_end(&mut answer);
        assert!(answer.len() < 100, "{answer:?}");
    }
    t.settle();
    assert_eq!(t.take_events(), [], "the phone's user isn't bothered with any of it");
    // They say nothing and stay: a sync gets through all the same, and then they are put out.
    let idle: Vec<TcpStream> = (0..12).map(|_| TcpStream::connect(t.at()).unwrap()).collect();
    assert!(t.sync(t.at()).is_ok());
    // Who sends a little now and then is put out as well.
    let (drip, started) = (idle[0].try_clone().unwrap(), Instant::now());
    while (&drip).write_all(&[0x16]).is_ok() {
        assert!(started.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(100));
    }
    t.settle();
    // More than there is room for: it goes on once they are out.
    let idle: Vec<TcpStream> = (0..60).map(|_| TcpStream::connect(t.at()).unwrap()).collect();
    assert!(t.sync(t.at()).is_err());
    t.settle();
    t.sync_ok();
    drop(idle);
}

#[test]
fn a_code_works_once_and_not_for_long() {
    let t = with_songs(&["a.wav"]);
    let mut other = with_songs(&["b.wav"]);
    other.computer = Computer::new(other.w.lib.clone(), Identity::new().unwrap(), "Laptop", Box::new(|_| Ok(())), None);
    // Another phone, which scanned another code.
    let mut p = t.code();
    other.code();
    let e = t.computer.pair(&mut p, other.at()).unwrap_err();
    assert!(e.is::<NotPaired>(), "{e:#}");
    // A phone that scanned a code of another computer.
    let e = other.computer.pair(&mut p, t.at()).unwrap_err();
    assert!(format!("{e:#}").contains("pair them again"), "{e:#}");
    assert_eq!((t.w.phone.computer().unwrap(), t.computer.devices().unwrap().len()), (None, 0));
    // It still works for the right one, once.
    t.computer.pair(&mut p, t.at()).unwrap();
    other.door.pair(Invitation::read(&p.invitation.text()).unwrap());
    assert!(t.computer.pair(&mut p, other.at()).unwrap_err().to_string().contains("too old"));
    assert_eq!(other.w.phone.computer().unwrap(), None);
    // Too late on the computer, and on the phone.
    let mut late = t.code();
    late.until = Instant::now();
    assert!(t.computer.pair(&mut late, t.at()).unwrap_err().to_string().contains("too old"));
    let hasty = Patience { code: Duration::from_millis(1), ..quick() };
    let door = Listener::open(other.w.phone.clone(), LOCAL.parse().unwrap(), hasty, |_| {}).unwrap();
    let mut p = t.computer.invite().unwrap();
    door.pair(Invitation::read(&p.invitation.text()).unwrap());
    std::thread::sleep(Duration::from_millis(5));
    assert_eq!(door.announcement(), None);
    assert!(t.computer.pair(&mut p, door.address()).is_err());
    assert_eq!(other.w.phone.computer().unwrap(), None);
}

#[test]
fn a_phone_goes_to_another_computer() {
    // (With a key of its own: the worlds of the tests all have the same one.)
    let t = with_songs(&["a.wav"]).paired();
    t.sync_ok();
    let w = World::empty();
    std::fs::copy(t.w.song("a.wav"), w.song("a.wav")).unwrap();
    let date = t.w.song("a.wav").metadata().unwrap().modified().unwrap();
    std::fs::File::options().append(true).open(w.song("a.wav")).unwrap().set_modified(date).unwrap();
    wav(&w.song("n.wav"), 9);
    w.scan();
    t.w.phone.record_play(&play(track(&t.w.p(), "a.wav"), 5)).unwrap();
    let mut second = Computer::new(w.lib.clone(), Identity::new().unwrap(), "Laptop", Box::new(|_| Ok(())), None);
    second.patience = quick();
    let mut p = second.invite().unwrap();
    t.door.pair(Invitation::read(&p.invitation.text()).unwrap());
    let phone = second.pair(&mut p, t.at()).unwrap();
    second.select(&phone.id, &Selection { everything: true, ..Default::default() }).unwrap();
    assert!(format!("{:#}", t.sync(t.at()).unwrap_err()).contains("pair them again"));
    let out = second.sync_at(&phone.id, &[], None, &Progress::default()).unwrap();
    assert_eq!((count(&w.c(), "play_events"), out.files.copied), (1, 1), "a.wav was there already");
    assert_eq!(t.w.songs_on_phone().into_keys().collect::<Vec<_>>(), ["a.wav", "n.wav"]);
}

#[test]
fn unpaired_and_paired_again() {
    let t = with_songs(&["a.wav", "b.wav"]).paired();
    t.sync_ok();
    let (a, b) = (track(&t.w.p(), "a.wav"), track(&t.w.p(), "b.wav"));
    t.w.phone.record_play(&play(a, 5)).unwrap();
    t.w.phone.create_playlist("Mine", &[a]).unwrap();
    t.sync_ok();
    t.take_events();
    let id = t.w.device.clone();
    t.computer.unpair(&id, &[t.at()]).unwrap();
    t.settle();
    assert_eq!(t.take_events(), [Event::Unpaired, Event::Announce]);
    assert_eq!((t.w.phone.computer().unwrap(), t.door.announcement(), t.computer.devices().unwrap().len()), (None, None, 0));
    assert!(t.sync(t.at()).unwrap_err().to_string().contains("isn't paired"));
    // The phone goes on with what it has.
    assert_eq!(t.w.songs_on_phone().len(), 2);
    t.w.phone.record_play(&play(b, 6_000)).unwrap();
    t.w.phone.add_to_playlist(playlist(&t.w.p(), "Mine").unwrap(), &[b], None).unwrap();
    assert!(t.w.phone.last().unwrap().is_some());
    let t = t.paired();
    assert_eq!(t.w.phone.last().unwrap(), None, "what to copy is chosen anew");
    assert!(t.sync_ok().changes);
    assert_eq!((count(&t.w.c(), "play_events"), list(&t.w.c(), "Mine")), (2, "a b".into()));

    // While the phone is away: it hears of it by not being known any more.
    let away = TcpListener::bind(LOCAL).unwrap().local_addr().unwrap();
    t.computer.unpair(&id, &[away]).unwrap();
    assert!(t.computer.devices().unwrap().is_empty());
    assert!(t.w.phone.computer().unwrap().is_some());
    let t = t.paired();
    assert_eq!(t.computer.devices().unwrap().len(), 1);
    t.sync_ok();
    // From the phone.
    t.w.phone.unpair().unwrap();
    assert_eq!(t.door.announcement(), None);
    assert!(t.sync(t.at()).unwrap_err().is::<HungUp>());
    t.settle();
    assert_eq!(t.w.songs_on_phone().len(), 2);
}

#[test]
fn pairing_cut_off_anywhere() {
    let whole = {
        let t = with_songs(&["a.wav"]);
        let net = Between::new(t.at(), Trouble::None);
        t.computer.pair(&mut t.code(), net.at).unwrap();
        t.settle();
        net.passed()
    };
    assert!(whole > 1_000, "{whole}");
    let all: Vec<(i64, bool)> = (0..=whole).step_by(11).chain(whole - 120..=whole).flat_map(|at| [(at, false), (at, true)]).collect();
    let did = in_parts("pairing_cut_off_anywhere", 2, &all, |&(at, gone)| {
        let t = with_songs(&["a.wav"]);
        let net = Between::new(t.at(), if gone { Trouble::Gone(at) } else { Trouble::Cut(at) });
        let mut p = t.code();
        let did = t.computer.pair(&mut p, net.at);
        t.settle();
        let (here, there) = (!t.computer.devices().unwrap().is_empty(), t.w.phone.computer().unwrap().is_some());
        let what = format!("cut after {at}, gone: {gone}: {did:?}, known here: {here}, there: {there}");
        assert!(here || !there, "the phone thinks it is paired: {what}");
        assert!(did.is_err() || there, "the computer thinks so: {what}");
        // The same code still works, or a new one does.
        net.becomes(Trouble::None);
        if did.is_err() && !there {
            t.computer.pair(&mut p, net.at).unwrap_or_else(|e| panic!("{what}, then {e:#}"));
        } else if did.is_err() {
            t.computer.pair(&mut t.code(), net.at).unwrap();
        }
        t.computer.select(&t.w.device, &Selection { everything: true, ..Default::default() }).unwrap();
        t.sync_ok();
        assert_eq!(t.computer.devices().unwrap().len(), 1);
        Some(format!("{} {here} {there}", did.is_ok()))
    });
    if !is_part() {
        // Cut early, cut so late that the computer finds out by asking again, and not at all.
        for way in ["false false false", "false true false", "true true true"] {
            assert!(did.iter().any(|d| d == way), "never: {way}");
        }
    }
}

#[test]
fn a_bad_network_only_costs_time() {
    let base = with_songs(&["a.wav", "b.wav", "c.wav", "d.wav", "e.wav", "f.wav"]).paired();
    let net = Between::new(base.at(), Trouble::None);
    base.sync(net.at).unwrap();
    let whole = net.passed();
    drop(net);
    let mut all = Vec::new();
    // Half of them at the end, where the songs go over three connections: most is the library.
    for i in 0..40 {
        let at = if i < 20 { whole * i / 20 + i } else { whole - whole / 10 * (40 - i) / 20 };
        all.extend([Trouble::Cut(at), Trouble::Gone(at), Trouble::Flip(at), Trouble::Stall(at)]);
    }
    let did = in_parts("a_bad_network_only_costs_time", 3, &all, |&trouble| {
        let t = with_songs(&["a.wav", "b.wav", "c.wav", "d.wav", "e.wav", "f.wav"]).paired();
        let net = Between::new(t.at(), trouble);
        let started = Instant::now();
        let out = t.sync(net.at);
        t.settle();
        // The phone's user hears of one sync, if it came to that, and of its end.
        let events = t.take_events();
        let events: Vec<&Event> = events.iter().filter(|e| !matches!(e, Event::Announce | Event::Paired(_))).collect();
        assert!(matches!(&events[..], [] | [Event::SyncStarted, Event::Synced(_)]), "{trouble:?}: {events:?}");
        if let Some(Event::Synced(Err(broke))) = events.last() {
            assert!(broke.lost, "{trouble:?}: {broke:?}");
        }
        assert!(started.elapsed() < Duration::from_secs(5), "{trouble:?} took {:?}", started.elapsed());
        // (Losing one of the three connections for songs isn't an error: the others do its part.)
        if let Ok(out) = &out {
            assert_eq!(out.files.copied + out.files.failed.len(), 6, "{trouble:?}");
        }
        net.becomes(Trouble::None);
        t.sync(net.at).unwrap_or_else(|e| panic!("{trouble:?}, then {e:#}"));
        t.settle();
        t.w.assert_same();
        Some(format!("{}", out.is_ok()))
    });
    if !is_part() {
        let lost = did.iter().filter(|d| *d == "false").count();
        println!("{lost} of {} syncs broke off", did.len());
        assert!(lost > 60 && lost + 5 < did.len(), "{lost} of {}", did.len());
    }
}

#[test]
fn one_slow_connection_does_not_time_out_the_others() {
    let names: Vec<String> = (0..12).map(|i| format!("{i:02}.wav")).collect();
    let t = with_songs(&names.iter().map(String::as_str).collect::<Vec<_>>()).paired();
    // 600 KB at 16 KB per 50 ms: twice the silence that is put up with.
    for s in &names {
        let mut more = std::fs::read(t.w.song(s)).unwrap();
        more.extend((0..600_000u32).map(|i| (i % 251) as u8));
        more.extend(s.as_bytes());
        std::fs::write(t.w.song(s), more).unwrap();
    }
    t.w.scan();
    let net = Between::new(t.at(), Trouble::Slow(50));
    let started = Instant::now();
    assert_eq!(t.sync(net.at).unwrap().files.copied, 12);
    assert!(started.elapsed() > Duration::from_millis(1_200), "it was too quick to tell: {:?}", started.elapsed());
    t.settle();
    t.w.assert_same();
}

#[test]
fn a_door_opens_again_where_it_was() {
    let t = with_songs(&["a.wav"]).paired();
    let at = t.at();
    let Two { w, mut door, .. } = t;
    for _ in 0..200 {
        drop(door);
        door = Listener::open(w.phone.clone(), at, quick(), |_| {}).unwrap();
        assert_eq!(door.address(), at);
    }
}

#[test]
fn a_closed_door() {
    let t = with_songs(&["a.wav"]).paired();
    let at = t.at();
    drop(t.door);
    std::thread::sleep(Duration::from_millis(50));
    assert!(t.computer.sync_at(&t.w.device, &[at], None, &Progress::default()).unwrap_err().is::<Unreachable>());
    // And the port is free again.
    drop(TcpListener::bind(at).unwrap());
}

/// Needs a network that lets this computer hear itself (mDNS on the loopback interface):
/// `cargo test -p vinile-sync --test network -- --ignored`.
#[test]
#[ignore]
fn the_phone_is_found() {
    use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
    use vinile_sync::find::Finder;
    let t = with_songs(&["a.wav"]);
    let (tell, seen) = std::sync::mpsc::channel();
    let local = "127.0.0.1".parse().unwrap();
    let _finder = Finder::start_on(Some(local), move |s| drop(tell.send(s))).unwrap();
    // The phone's part, which Android does for it.
    let daemon = ServiceDaemon::new().unwrap();
    daemon.disable_interface(IfKind::All).unwrap();
    daemon.enable_interface(local).unwrap();
    let announce = |a: &Announcement| {
        let text = a.text();
        let info = ServiceInfo::new("_vinile._tcp.local.", "Vinile test", "vinile-test.local.", local, a.port, &text[..]).unwrap();
        daemon.register(info).unwrap();
    };
    let wait = |what: &dyn Fn(&vinile_sync::find::Seen) -> bool| {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let s = seen.recv_timeout(until.saturating_duration_since(Instant::now())).expect("not seen in 10 s");
            if what(&s) {
                return s;
            }
        }
    };
    let mut p = t.code();
    announce(&t.door.announcement().unwrap());
    let s = wait(&|s| s.id == p.invitation.id());
    let phone = t.computer.pair(&mut p, s.at[0]).unwrap();
    announce(&t.door.announcement().unwrap());
    let s = wait(&|s| s.id == phone.id);
    t.computer.sync_at(&phone.id, &s.at, None, &Progress::default()).unwrap();
    t.door.want_sync(true);
    announce(&t.door.announcement().unwrap());
    let started = Instant::now();
    let again = wait(&|n| n.id == phone.id && n.want == s.want + 1 && n.by_hand && !s.by_hand);
    println!("a wish to sync is heard after {:?}", started.elapsed());
    assert_eq!(again.at, s.at);
    let _ = daemon.shutdown();
}
