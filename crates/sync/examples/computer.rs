//! A pretend computer, to try the app on a phone without the desktop app:
//!
//! ```text
//! cargo run -p vinile-sync --example computer -- <folder> <music folder> [address of the phone]
//! ```
//!
//! It keeps its library in the folder, made by scanning the music folder (give it one with copies:
//! playlists changed on the phone are written there), finds the phone on the network, and takes
//! commands, one a line:
//!
//! ```text
//! code             show a pairing code: as text, and as code.svg in the folder
//! sync | stop      go ahead with a sync, or end it
//! yes              the same, and songs that are gone here can be deleted there
//! all | liked      what to copy
//! scan             look for changes in the music folder
//! auto on|off      sync when the phone asks (its button always works)
//! unpair | quit
//! ```

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::BufRead;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vinile_library::{AppPaths, Library, Options};
use vinile_sync::find::{Finder, Seen};
use vinile_sync::listen::PORT;
use vinile_sync::{Computer, Identity, Invitation, Pairing, Progress, Selection};

fn svg(i: &Invitation) -> anyhow::Result<String> {
    let (n, dark) = i.squares()?;
    let mut s = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-4 -4 {0} {0}" width="{1}" height="{1}"><rect x="-4" y="-4" width="100%" height="100%" fill="#fff"/><path d=""##, n + 8, (n + 8) * 10);
    for (k, _) in dark.iter().enumerate().filter(|(_, d)| **d) {
        write!(s, "M{} {}h1v1h-1z", k % n, k / n)?;
    }
    Ok(s + "\"/></svg>\n")
}

struct Desk {
    computer: Computer,
    seen: Mutex<HashMap<String, Seen>>,
    code: Mutex<Option<Pairing>>,
    /// What the phone asked for last, and was given.
    answered: Mutex<u64>,
    auto: AtomicBool,
    syncing: Mutex<Option<Arc<Progress>>>,
    typed: Option<SocketAddr>,
}

impl Desk {
    fn phone(&self) -> anyhow::Result<vinile_sync::computer::Device> {
        self.computer.devices()?.pop().ok_or_else(|| anyhow::anyhow!("no phone is paired"))
    }

    fn places(&self, id: &str) -> Vec<SocketAddr> {
        let seen = self.seen.lock().unwrap().get(id).map_or_else(Vec::new, |s| s.at.clone());
        self.typed.into_iter().chain(seen).collect()
    }

    fn sync(self: &Arc<Self>, agreed: bool) -> anyhow::Result<()> {
        let mut now = self.syncing.lock().unwrap();
        anyhow::ensure!(now.is_none(), "there is one under way");
        let phone = self.phone()?;
        let p = Arc::new(Progress::default());
        *now = Some(p.clone());
        let d = self.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let agreed = if agreed { d.computer.held(&phone.id).ok().flatten().map(|g| g.songs) } else { None };
            let out = d.computer.sync_at(&phone.id, &d.places(&phone.id), agreed, &p);
            println!("synced in {:.1?}: {out:?}\n  {:?}", started.elapsed(), p.now());
            *d.syncing.lock().unwrap() = None;
        });
        Ok(())
    }

    /// The phone is there, and may want something.
    fn saw(self: &Arc<Self>, s: Seen) {
        println!("seen: {s:?}");
        let (id, at, want, by_hand) = (s.id.clone(), s.at.clone(), s.want, s.by_hand);
        self.seen.lock().unwrap().insert(id.clone(), s);
        self.try_code(&id, &at);
        let begun = self.phone().is_ok_and(|p| p.id == id && p.last.is_some());
        let new = std::mem::replace(&mut *self.answered.lock().unwrap(), want) != want;
        if begun && new && (by_hand || self.auto.load(Ordering::Relaxed)) {
            println!("the phone asks{}: {:?}", if by_hand { " (the button)" } else { "" }, self.sync(false));
        }
    }

    fn try_code(&self, id: &str, at: &[SocketAddr]) {
        let mut code = self.code.lock().unwrap();
        let Some(p) = code.as_mut().filter(|p| p.invitation.id() == id || self.typed.is_some()) else { return };
        for at in self.typed.iter().chain(at) {
            match self.computer.pair(p, *at) {
                Ok(phone) => {
                    println!("paired: {phone:?}");
                    *code = None;
                    return;
                }
                Err(e) => println!("{at}: {e:#}"),
            }
        }
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, music, rest @ ..] = &args[..] else { anyhow::bail!("computer <folder> <music folder> [address of the phone]") };
    let typed = rest.first().map(|a| a.parse().or_else(|_| a.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, PORT)))).transpose()?;
    let (dir, music) = (Path::new(dir), Path::new(music));
    std::fs::create_dir_all(dir)?;
    let new = !AppPaths::under(dir).db().exists();
    let lib = Library::open(music, AppPaths::under(dir), Options { auto_repair_playlists: false, ignore: Vec::new() })?.0;
    // (One that is there is taken as it is, also without its songs: `scan` looks at the folder.)
    if new {
        println!("{:?}", lib.reconcile(false)?);
    }
    // Its own key, kept so the phone knows it the next time.
    let key = dir.join("key");
    let me = match std::fs::read_to_string(&key) {
        Ok(k) => Identity::from_secret(&k)?,
        Err(_) => {
            let me = Identity::new()?;
            std::fs::write(&key, me.secret())?;
            me
        }
    };
    let trash = |p: &Path| Ok(std::fs::remove_file(p)?);
    let desk = Arc::new(Desk {
        computer: Computer::new(lib, me, "pretend-computer", Box::new(trash), None),
        seen: Mutex::default(),
        code: Mutex::default(),
        answered: Mutex::default(),
        auto: AtomicBool::new(true),
        syncing: Mutex::default(),
        typed,
    });
    let d = desk.clone();
    let _finder = Finder::start(move |s| d.saw(s))?;

    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let choose = |s: Selection| -> anyhow::Result<()> {
            desk.computer.select(&desk.phone()?.id, &s)?;
            println!("{:?}", s.size(&desk.computer.library().reader()?)?);
            Ok(())
        };
        let did = match line.trim() {
            "quit" => break,
            "code" => (|| {
                let p = desk.computer.invite()?;
                std::fs::write(dir.join("code.svg"), svg(&p.invitation)?)?;
                println!("{}", p.invitation.text());
                let id = p.invitation.id();
                *desk.code.lock().unwrap() = Some(p);
                // (Without finding it on the network: knock until it answers.)
                let d = desk.clone();
                std::thread::spawn(move || {
                    while d.typed.is_some() && d.code.lock().unwrap().as_ref().is_some_and(|p| p.invitation.id() == id && Instant::now() < p.until) {
                        d.try_code(&id, &[]);
                        std::thread::sleep(Duration::from_secs(1));
                    }
                });
                Ok(())
            })(),
            "sync" => desk.sync(false),
            "yes" => desk.sync(true),
            "stop" => {
                if let Some(p) = desk.syncing.lock().unwrap().as_ref() {
                    p.stop();
                }
                Ok(())
            }
            "all" => choose(Selection { everything: true, ..Default::default() }),
            "liked" => choose(Selection { liked: true, ..Default::default() }),
            "scan" => desk.computer.library().reconcile(false).map(|r| println!("{r:?}")),
            "auto on" => {
                desk.auto.store(true, Ordering::Relaxed);
                Ok(())
            }
            "auto off" => {
                desk.auto.store(false, Ordering::Relaxed);
                Ok(())
            }
            "unpair" => desk.phone().and_then(|p| desk.computer.unpair(&p.id, &desk.places(&p.id))),
            _ => Err(anyhow::anyhow!("code, sync, yes, stop, all, liked, scan, auto on, auto off, unpair or quit")),
        };
        println!("{}", did.map_or_else(|e| format!("{e:#}"), |()| "ok".into()));
    }
    Ok(())
}
