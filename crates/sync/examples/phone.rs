//! A pretend phone on this computer, to try Settings → Phone without one:
//!
//! ```text
//! cargo run -p vinile-sync --example phone -- <folder> [address]
//! ```
//!
//! It keeps its data and its copies of the songs in the folder, listens at the address (by
//! default this computer's own on the network), and tells the network so, as the app on Android
//! does. Then it takes commands, one a line:
//!
//! ```text
//! pair VINILE:…    the code was scanned (zbarimg reads it from a screenshot)
//! sync             ask the computer to sync
//! play | like      the next song that is here
//! list NAME        make a playlist of the first three songs
//! room GB          say that so much is free (none: what there is)
//! quit
//! ```

use std::io::BufRead;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, mpsc};

use mdns_sd::{ServiceDaemon, ServiceInfo};
use vinile_library::plays::{End, PlayEvent};
use vinile_sync::listen::{PORT, SERVICE};
use vinile_sync::phone::Song;
use vinile_sync::{Event, Invitation, Listener, Patience, Phone, PhoneOptions, files};

/// The address other devices of the network see (nothing is sent to find it).
fn own_address() -> anyhow::Result<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0")?;
    s.connect("192.0.2.1:9")?;
    Ok(s.local_addr()?.ip())
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().ok_or_else(|| anyhow::anyhow!("phone <folder> [address]"))?;
    let dir = Path::new(&dir);
    let ip = args.next().map_or_else(own_address, |a| Ok(a.parse()?))?;
    std::fs::create_dir_all(dir.join("Music"))?;

    let room = Arc::new(AtomicI64::new(-1));
    let mut o = PhoneOptions::new(&dir.join("data"), &dir.join("Music"));
    o.name = "Pretend phone".into();
    let r = room.clone();
    o.free = Box::new(move |p| u64::try_from(r.load(Ordering::Relaxed)).ok().or_else(|| files::free_space(p)));
    let phone = Arc::new(Phone::open(o)?);

    let (tell, events) = mpsc::channel();
    let door = Arc::new(Listener::open(phone.clone(), SocketAddr::new(ip, PORT), Patience::default(), move |e| drop(tell.send(e)))?);
    println!("listening at {}", door.address());
    let daemon = ServiceDaemon::new()?;
    let d = door.clone();
    let say = move || -> anyhow::Result<()> {
        let Some(a) = d.announcement() else { return Ok(()) };
        let text = [("id", a.id), ("want", a.want.to_string())];
        daemon.register(ServiceInfo::new(&format!("{SERVICE}.local."), "Pretend phone", "vinile-pretend-phone.local.", ip, a.port, &text[..])?)?;
        Ok(())
    };
    say()?;
    std::thread::spawn(move || {
        for e in events {
            println!("{e:?}");
            if e == Event::Announce
                && let Err(e) = say()
            {
                println!("{e:#}");
            }
        }
    });

    let mut next = 0;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let (what, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        // The songs that are here.
        let here: Vec<i64> = phone.library().map_or_else(|| Ok(Vec::new()), |lib| {
            let c = lib.reader()?;
            let all: Vec<i64> = c.prepare("SELECT id FROM tracks WHERE missing_since IS NULL ORDER BY path")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
            anyhow::Ok(all.into_iter().filter(|id| matches!(phone.song(*id), Ok(Song::Here(_)))).collect())
        })?;
        let did = match (what, here.get(next % here.len().max(1))) {
            ("quit", _) => break,
            ("pair", _) => Invitation::read(rest).map(|i| door.pair(i)),
            ("sync", _) => {
                door.want_sync();
                Ok(())
            }
            ("room", _) => {
                room.store(rest.parse::<f64>().map_or(-1, |gb| (gb * 1e9) as i64), Ordering::Relaxed);
                Ok(())
            }
            ("play", Some(&t)) => {
                next += 1;
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64;
                phone.record_play(&PlayEvent { track_id: t, started_at_ms: now - 60_000, ms_played: 60_000, duration_ms: Some(60_000), context: None, end: End::Finished })
            }
            ("like", Some(&t)) => {
                next += 1;
                phone.set_like(t, true)
            }
            ("list", Some(_)) => phone.create_playlist(rest, &here[..here.len().min(3)]).map(drop),
            (_, None) => Err(anyhow::anyhow!("no songs here yet")),
            _ => Err(anyhow::anyhow!("pair, sync, play, like, list, room or quit")),
        };
        println!("{}", did.map_or_else(|e| format!("{e:#}"), |()| "ok".into()));
    }
    Ok(())
}
