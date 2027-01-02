//! The app's core against the computer's side, over a real connection on this computer.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vinile_library::{AppPaths, Library, Options};
use vinile_mobile::core::{Core, News, Watcher};
use vinile_sync::listen::PORT;
use vinile_sync::{Computer, Identity, Progress, Selection};

#[derive(Default)]
struct Heard(Mutex<Vec<News>>);

impl Watcher for Heard {
    fn heard(&self, news: News) {
        self.0.lock().unwrap().push(news);
    }
}

impl Heard {
    fn take(&self) -> Vec<News> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }

    /// (The last word of the phone comes a moment after the computer's.)
    fn until(&self, last: impl Fn(&News) -> bool) -> Vec<News> {
        let end = Instant::now() + Duration::from_secs(5);
        while !self.0.lock().unwrap().iter().any(&last) {
            assert!(Instant::now() < end, "{:?}", self.take());
            std::thread::sleep(Duration::from_millis(5));
        }
        self.take()
    }
}

/// A second of noise.
fn wav(path: &Path, seed: u32) {
    let (rate, n) = (8000u32, 8000u32);
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + n * 2).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    for v in [1u16, 1] {
        b.extend(v.to_le_bytes());
    }
    b.extend(rate.to_le_bytes());
    b.extend((rate * 2).to_le_bytes());
    for v in [2u16, 16] {
        b.extend(v.to_le_bytes());
    }
    b.extend(b"data");
    b.extend((n * 2).to_le_bytes());
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    for _ in 0..n {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        b.extend((x as i16).to_le_bytes());
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

#[test]
fn from_the_code_to_the_songs() {
    let t = tempfile::tempdir().unwrap();
    let at = |p: &str| t.path().join(p);
    for (i, s) in ["A/one.wav", "A/two.wav", "B/three.wav"].iter().enumerate() {
        wav(&at("Music").join(s), i as u32 + 1);
    }
    let (lib, _) = Library::open(&at("Music"), AppPaths::under(&at("desk")), Options { auto_repair_playlists: false, ignore: Vec::new() }).unwrap();
    lib.reconcile(false).unwrap();
    let desk = Computer::new(lib, Identity::new().unwrap(), "Desk", Box::new(|p| Ok(std::fs::remove_file(p)?)), None);

    let heard = Arc::new(Heard::default());
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let open = || Core::open(text(&at("phone")), text(&at("PhoneMusic")), "Poco".into(), heard.clone()).unwrap();
    let core = open();
    let s = core.state().unwrap();
    assert_eq!((s.computer, s.address, s.songs, s.last), (None, None, 0, None));
    assert_eq!(core.announcement(), None, "no door");

    // The code comes before the Wi-Fi does.
    let mut code = desk.invite().unwrap();
    assert!(core.pair("https://example.com".into()).unwrap_err().to_string().contains("isn't a code from Vinile"));
    core.pair(code.invitation.text()).unwrap();
    assert!(core.state().unwrap().invited && heard.take().is_empty());
    core.listen("127.0.0.1".into()).unwrap();
    let a = core.announcement().unwrap();
    assert_eq!((a.service.as_str(), a.text[0].key.as_str(), a.text[0].value.as_str()), ("_vinile._tcp", "id", code.invitation.id().as_str()));
    // Another Wi-Fi: the code still counts.
    core.listen("127.0.0.1".into()).unwrap();
    let address = core.state().unwrap().address.unwrap();
    let door = || {
        let a = core.state().unwrap().address.unwrap();
        a.parse().unwrap_or_else(|_| SocketAddr::new(a.parse::<IpAddr>().unwrap(), PORT))
    };
    assert!(address.starts_with("127.0.0.1"), "{address}");
    let phone = desk.pair(&mut code, door()).unwrap();
    assert_eq!(phone.name, "Poco");
    let news = heard.until(|n| matches!(n, News::Paired { .. }));
    assert!(news.contains(&News::Paired { computer: "Desk".into() }), "{news:?}");
    let s = core.state().unwrap();
    assert_eq!((s.computer.as_deref(), s.invited), (Some("Desk"), false));

    desk.select(&phone.id, &Selection { everything: true, ..Default::default() }).unwrap();
    let sync = || {
        let out = desk.sync_at(&phone.id, &[door()], None, &Progress::default()).unwrap();
        let news = heard.until(|n| matches!(n, News::Synced));
        assert!(news.contains(&News::SyncStarted), "{news:?}");
        out
    };
    assert_eq!(sync().files.copied, 3);
    let s = core.state().unwrap();
    let last = s.last.unwrap();
    assert_eq!((s.songs, s.missing, last.copied, last.held, last.need), (3, 0, 3, false, None));
    assert!(s.bytes > 40_000 && s.free.is_some() && core.copying().is_none());
    assert_eq!(core.wall(10).unwrap().covers, Vec::<String>::new(), "these songs have none");

    // What the screens draw from.
    use vinile_mobile::shelf::{Place, Top};
    let shelf = core.shelf().unwrap().unwrap();
    let b = shelf.books();
    assert_eq!(b.tracks.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["one", "three", "two"]);
    assert!(b.tracks.iter().all(|t| t.place == Place::Here && t.ms == 1000 && t.picture.is_none() && t.plays == 0), "{b:?}");
    assert_eq!(b.tracks_by_title.letters.iter().map(|l| (l.letter.as_str(), l.at)).collect::<Vec<_>>(), [("O", 0), ("T", 1)]);
    assert!(b.tracks_by_plays.items.is_empty() && b.liked.is_empty() && b.playlists.is_empty());
    let hits = shelf.search("Thrée".into());
    assert_eq!((hits.top, hits.tracks), (Some(Top::Track { at: 1 }), vec![1]));
    assert!(shelf.search("zzz".into()).top.is_none() && shelf.search(" ".into()).tracks.is_empty());
    let id = |title: &str| b.tracks.iter().find(|t| t.title == title).unwrap().id;
    core.like(id("one"), true).unwrap();
    core.like(id("two"), true).unwrap();
    let list = core.create_playlist(" Mine ".into(), vec![id("two")]).unwrap();
    core.add_to_playlist(list, vec![id("one"), id("three")]).unwrap();
    core.remove_from_playlist(list, 1, "A/one.wav".into()).unwrap();
    let b = core.shelf().unwrap().unwrap().books();
    let mine = &b.playlists[0];
    assert_eq!((mine.id, mine.title.as_str(), b.liked), (list, "Mine", vec![id("two"), id("one")]));
    assert_eq!(mine.entries.iter().map(|e| e.track.unwrap()).collect::<Vec<_>>(), [2, 1]);
    core.rename_playlist(list, "Ours".into()).unwrap();
    sync();
    assert!(at("Music/Ours.m3u8").is_file(), "the computer has it too");

    // One goes, and comes back when asked for.
    std::fs::remove_file(at("PhoneMusic/A/two.wav")).unwrap();
    assert_eq!(sync().files.missing, 1);
    let gone = core.missing().unwrap();
    assert_eq!((gone.len(), gone[0].title.as_str(), core.state().unwrap().missing), (1, "two", 1));
    assert_eq!(core.shelf().unwrap().unwrap().books().tracks[2].place, Place::Gone);
    core.copy_again(None).unwrap();
    let want = |c: &Core| c.announcement().unwrap().text;
    let before = want(&core);
    core.want_sync(true);
    assert!(want(&core) != before && want(&core).iter().any(|t| t.key == "hand"));
    assert_eq!(sync().files.copied, 1);

    // The app is closed and opened again.
    core.stop_listening();
    assert_eq!(core.announcement(), None);
    drop(core);
    let core = open();
    assert_eq!((core.state().unwrap().computer.as_deref(), core.state().unwrap().songs), (Some("Desk"), 3));
    core.unpair().unwrap();
    assert_eq!((core.state().unwrap().computer, core.state().unwrap().songs), (None, 3), "the songs stay");
}
