//! Random lives of a computer and a phone: everything that can be done on either, syncs cut off
//! or crashed at random, clocks apart, a computer put back to an old backup. At the end both are
//! the same, and nothing is lost that nobody removed.
//!
//! `VINILE_SYNC_RUNS=5000 cargo test --release -p vinile-sync --test random` runs more of them;
//! `VINILE_SYNC_FROM=5000` with it others, and `VINILE_SYNC_SEED=123` one.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use common::*;
use rusqlite::Connection;
use vinile_library::Library;
use vinile_library::edit::EntryRef;
use vinile_library::mixes::ResumePoint;

/// Enough randomness, the same for the same seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.roll(n) == 0
    }

    fn of<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.roll(v.len())]
    }
}

const SONGS: usize = 40;

/// What has to be true at the end. Songs are known by their number, whatever their file is called.
#[derive(Default)]
struct Expected {
    /// Plays of each song, by where: only the computer's own can be lost, by a restore.
    phone_plays: BTreeMap<usize, usize>,
    computer_plays: BTreeMap<usize, usize>,
    /// (song, what) → by device, what it did last and in which round of syncs.
    likes: BTreeMap<usize, [Option<(usize, bool)>; 2]>,
    /// Songs put in a playlist (each once in its life, so nothing else brings it back).
    added: BTreeSet<usize>,
    /// Those someone took out, or that were in a playlist someone deleted.
    removed: BTreeSet<usize>,
    dropped: BTreeSet<usize>,
    /// Taken out by the phone, by the computer, since the last sync. When that side then deletes
    /// the playlist, and it comes back, it is as the other side had it: with them.
    just_removed: [BTreeSet<usize>; 2],
    /// After a restore, what was taken out may come back.
    restored: bool,
    /// The computer gave a playlist another title.
    renamed: bool,
    /// It crashed in the last sync: it may have a playlist it doesn't know is the phone's.
    crashed: bool,
    /// Renamed after such a crash, it isn't recognised, and there may be a second copy.
    unknown: bool,
}

struct Life {
    w: World,
    dice: Dice,
    x: Expected,
    round: usize,
    time: i64,
    backup: Option<(Vec<u8>, BTreeMap<usize, usize>)>,
    log: Vec<String>,
}

/// The number of the song a file is, from its title.
fn number(name: &str) -> usize {
    name.trim_start_matches("moved/").trim_start_matches('s')[..2].parse().unwrap()
}

fn song(c: &Connection, n: usize) -> i64 {
    c.query_row("SELECT id FROM tracks WHERE path LIKE ?1", [format!("%s{n:02}%")], |r| r.get(0)).unwrap()
}

fn playlists(c: &Connection) -> Vec<(i64, String)> {
    let mut q = c.prepare("SELECT id, title FROM playlists ORDER BY id").unwrap();
    q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
}

fn entries(c: &Connection, id: i64) -> Vec<EntryRef> {
    let mut q = c.prepare("SELECT position, location FROM playlist_entries WHERE playlist_id = ?1 ORDER BY position").unwrap();
    q.query_map([id], |r| Ok(EntryRef { position: r.get::<_, i64>(0)? as usize, location: r.get(1)? })).unwrap().map(Result::unwrap).collect()
}

impl Life {
    fn new(seed: u64, base: &World) -> Life {
        let mut dice = Dice(seed);
        let w = base.copy();
        w.skew.store(*dice.of(&[0, 0, 5_000, -5_000, 86_400_000, -86_400_000]), Ordering::SeqCst);
        Life { w, dice, x: Expected::default(), round: 0, time: 0, backup: None, log: Vec::new() }
    }

    fn fresh_song(&mut self) -> Option<usize> {
        let free: Vec<usize> = (0..SONGS).filter(|n| !self.x.added.contains(n)).collect();
        (!free.is_empty()).then(|| *self.dice.of(&free))
    }

    fn act(&mut self, phone: bool) {
        let w = &self.w;
        let c = if phone { w.p() } else { w.c() };
        let n = self.dice.roll(SONGS);
        let id = song(&c, n);
        let lists = playlists(&c);
        let what = self.dice.roll(if phone { 11 } else { 14 });
        let side = if phone { "phone" } else { "computer" };
        self.time += 1;
        let pick = (!lists.is_empty()).then(|| self.dice.of(&lists).clone());
        match what {
            0 | 1 => {
                let e = play(id, if phone { 1_000_000_000_000 } else { 0 } + self.time * 1_000_000);
                let counts = if phone { w.phone.record_play(&e).unwrap(); &mut self.x.phone_plays } else { w.lib.record_play(&e).unwrap(); &mut self.x.computer_plays };
                *counts.entry(n).or_default() += 1;
                self.log.push(format!("{side} plays {n}"));
            }
            2 => {
                let on = Library::likes(&c).unwrap().contains(&id);
                if phone { w.phone.set_like(id, !on).unwrap() } else { w.lib.set_like(id, !on).unwrap() }
                self.x.likes.entry(n).or_default()[phone as usize] = Some((self.round, !on));
                self.log.push(format!("{side} likes {n}: {}", !on));
            }
            3 => {
                let p = ResumePoint { context: pick.map_or("library:liked".into(), |p| format!("playlist:{}", p.0)), track_id: id, position_ms: self.time, finished: false, shuffled: false, heard: vec![id], updated_at_ms: now_ms() };
                if phone { w.phone.save_resume_point(&p).unwrap() } else { w.lib.save_resume_point(&p).unwrap() }
            }
            4 => {
                let (mood, ms) = (self.dice.one_in(2), self.dice.roll(3) as i64 * 100);
                if phone {
                    w.phone.set_mood_exclusion(id, "happy", mood).unwrap();
                    w.phone.set_lyrics_offset(id, ms).unwrap();
                } else {
                    w.lib.set_mood_exclusion(id, "happy", mood).unwrap();
                    w.lib.set_lyrics_offset(id, ms).unwrap();
                }
            }
            5 | 6 => {
                let Some(new) = self.fresh_song() else { return };
                let (w, t) = (&self.w, song(&c, new));
                match pick {
                    Some((p, title)) => {
                        let at = self.dice.one_in(2).then(|| self.dice.roll(entries(&c, p).len() + 1));
                        if phone { w.phone.add_to_playlist(p, &[t], at).unwrap() } else { w.lib.add_to_playlist(p, &[t], at).map(drop).unwrap() }
                        self.log.push(format!("{side} adds {new} to {title} at {at:?}"));
                    }
                    None => {
                        if phone { w.phone.create_playlist("P0", &[t]).map(drop).unwrap() } else { w.lib.create_playlist("P0", &[t]).map(drop).unwrap() }
                        self.log.push(format!("{side} makes P0 with {new}"));
                    }
                }
                self.x.added.insert(new);
            }
            7 => {
                // Few names, so both sides often make the same one.
                let title = format!("P{}", self.dice.roll(4));
                if lists.iter().any(|l| l.1 == title) || w.song(&format!("{title}.m3u8")).exists() && !phone {
                    return;
                }
                let Some(new) = self.fresh_song() else { return };
                let (w, t) = (&self.w, song(&c, new));
                let made = if phone { w.phone.create_playlist(&title, &[t]) } else { w.lib.create_playlist(&title, &[t]) };
                if made.is_ok() {
                    self.x.added.insert(new);
                    self.log.push(format!("{side} makes {title} with {new}"));
                }
            }
            8 | 9 => {
                let Some((p, title)) = pick else { return };
                let all = entries(&c, p);
                if all.is_empty() {
                    return;
                }
                let e = self.dice.of(&all).clone();
                let w = &self.w;
                if what == 8 {
                    if phone { w.phone.remove_from_playlist(p, std::slice::from_ref(&e)).unwrap() } else { w.lib.remove_from_playlist(p, std::slice::from_ref(&e)).map(drop).unwrap() }
                    self.log.push(format!("{side} takes {} out of {title}", e.location));
                    self.x.removed.insert(number(&e.location));
                    self.x.just_removed[phone as usize].insert(number(&e.location));
                    if self.x.crashed && !phone {
                        // Put there by a change that is made again: once more, then.
                        self.x.dropped.insert(number(&e.location));
                    }
                } else {
                    let to = self.dice.roll(all.len() + 1);
                    if phone { w.phone.move_in_playlist(p, std::slice::from_ref(&e), to).unwrap() } else { w.lib.move_in_playlist(p, std::slice::from_ref(&e), to).unwrap() }
                    self.log.push(format!("{side} moves {} in {title} to {to}", e.location));
                }
            }
            10 => {
                let Some((p, title)) = pick else { return };
                if self.dice.one_in(3) {
                    self.x.dropped.extend(entries(&c, p).iter().map(|e| number(&e.location)));
                    let just = std::mem::take(&mut self.x.just_removed[phone as usize]);
                    self.x.dropped.extend(just);
                    self.log.push(format!("{side} deletes {title}"));
                    if phone {
                        self.w.phone.delete_playlist(p).unwrap();
                    } else {
                        // With what the library hasn't seen in it yet.
                        let file = self.w.lib.playlist_path(p).unwrap();
                        let text = std::fs::read_to_string(&file).unwrap();
                        self.x.dropped.extend(text.lines().filter(|l| !l.starts_with('#')).map(number));
                        std::fs::remove_file(file).unwrap();
                        self.w.scan();
                    }
                } else {
                    let to = format!("P{}", self.dice.roll(6));
                    let done = if phone { self.w.phone.rename_playlist(p, &to) } else { self.w.lib.rename_playlist(p, &to) };
                    if done.is_ok() {
                        self.x.renamed |= !phone;
                        self.x.unknown |= !phone && self.x.crashed;
                        self.log.push(format!("{side} renames {title} to {to}"));
                    }
                }
            }
            // Only on the computer, by other programs.
            11 => {
                let path: String = c.query_row("SELECT path FROM tracks WHERE id = ?1", [id], |r| r.get(0)).unwrap();
                let to = if path.starts_with("moved/") { format!("s{n:02}.wav") } else { format!("moved/s{n:02} x{}.wav", self.time) };
                std::fs::create_dir_all(w.song("moved")).unwrap();
                std::fs::rename(w.song(&path), w.song(&to)).unwrap();
                w.scan();
                self.log.push(format!("{path} becomes {to}"));
            }
            12 => {
                let Some((p, title)) = pick else { return };
                let Some(new) = self.fresh_song() else { return };
                let path: String = c.query_row("SELECT path FROM tracks WHERE id = ?1", [song(&c, new)], |r| r.get(0)).unwrap();
                let file = self.w.lib.playlist_path(p).unwrap();
                let text = std::fs::read_to_string(&file).unwrap();
                std::fs::write(&file, format!("{text}# by hand\n{path}\n")).unwrap();
                if self.dice.one_in(2) {
                    self.w.scan(); // or only the sync notices
                }
                self.x.added.insert(new);
                self.log.push(format!("another program adds {new} to {title}"));
            }
            _ => {
                let Some((p, title)) = pick else { return };
                let file = self.w.lib.playlist_path(p).unwrap();
                let to = file.with_file_name(format!("P{}.m3u8", self.dice.roll(6)));
                if !to.exists() {
                    std::fs::rename(&file, &to).unwrap();
                    self.w.scan();
                    self.x.unknown |= self.x.crashed;
                    self.log.push(format!("another program renames the file of {title} to {}", to.display()));
                }
            }
        }
    }

    fn sync(&mut self) {
        self.time += 1;
        let way = self.dice.roll(10);
        let (mut bytes, mut stop) = (WHOLE, None);
        match way {
            0..=2 => bytes = self.dice.roll(*[2_000, 20_000, 400_000].get(way).unwrap()) as i64,
            3 => stop = Some(self.chance(8)),
            4 => {
                let h = self.chance(8);
                self.w.restart_phone(Some(h));
            }
            _ => {}
        }
        // Someone uses the phone meanwhile.
        let busy = self.dice.one_in(4).then(|| {
            let n = self.dice.roll(SONGS);
            let (phone, id, at) = (self.w.phone.clone(), song(&self.w.p(), n), 1_000_000_000_000 + self.time * 1_000_000 + 500);
            (n, std::thread::spawn(move || (0..5).filter(|i| phone.record_play(&play(id, at + i * 1_000)).is_ok()).count()))
        });
        let (c, p) = self.w.sync_until(bytes, false, stop);
        let crashed = way == 3 && c.is_err() || way == 4 && p.is_err();
        self.x.crashed |= crashed;
        if let Some((n, t)) = busy {
            // One that failed (the crash) is in the list all the same.
            t.join().unwrap();
            *self.x.phone_plays.entry(n).or_default() += 5;
        }
        self.log.push(format!("sync {way} ({bytes} bytes): {}", match (&c, &p) { (Ok(_), Ok(_)) => "done".into(), (c, p) => format!("{:?} / {:?}", c.as_ref().err().map(|e| e.to_string()), p.as_ref().err().map(|e| e.to_string())) }));
        if let Ok(c) = &c {
            assert!(c.problems.is_empty(), "{:?}", c.problems);
        }
        if c.is_ok() && p.is_ok() {
            self.round += 1;
            self.x.crashed = false;
            self.x.just_removed = Default::default();
        } else if bytes == WHOLE {
            assert!(crashed, "a sync failed by itself: {c:?} / {p:?}");
        }
        if crashed || way == 4 || self.dice.one_in(6) {
            self.w.restart();
        }
    }

    /// Stops at a random step.
    fn chance(&mut self, steps: usize) -> vinile_sync::Halt {
        let (nth, seen) = (self.dice.roll(steps), AtomicUsize::new(0));
        // (What is done meanwhile isn't a sync's: it can't stop it.)
        Box::new(move |step| step != "change kept" && seen.fetch_add(1, Ordering::SeqCst) >= nth)
    }

    /// The computer's library goes back to what it was; its files stay.
    fn restore(&mut self) {
        let db = self.w.lib.paths().db();
        match self.backup.take() {
            None => {
                let to = self.w.tmp.path().join("backup.db");
                let _ = std::fs::remove_file(&to);
                Connection::open(&db).unwrap().execute("VACUUM INTO ?1", [to.to_str().unwrap()]).unwrap();
                self.backup = Some((std::fs::read(&to).unwrap(), self.x.computer_plays.clone()));
                self.log.push("backup".into());
            }
            Some((bytes, plays)) => {
                self.w.lib = Arc::clone(&World::empty().lib);
                for f in ["library.db-wal", "library.db-shm"] {
                    let _ = std::fs::remove_file(db.with_file_name(f));
                }
                std::fs::write(&db, bytes).unwrap();
                self.x.computer_plays = plays;
                self.x.restored = true;
                self.w.restart();
                self.log.push("restore".into());
            }
        }
    }

    fn live(&mut self) {
        let with_restores = self.dice.one_in(4);
        for _ in 0..3 + self.dice.roll(5) {
            for _ in 0..self.dice.roll(8) {
                let phone = self.dice.one_in(2);
                self.act(phone);
            }
            if with_restores && self.dice.one_in(3) {
                self.restore();
            }
            self.sync();
        }
        self.w.restart();
        self.w.sync_ok();
        self.w.assert_same();
        assert!(!self.w.sync_ok().changes);
        self.w.assert_same();
        self.check();
    }

    fn check(&self) {
        let (c, x) = (self.w.c(), &self.x);
        // Each play once.
        let mut plays = x.phone_plays.clone();
        x.computer_plays.iter().for_each(|(n, k)| *plays.entry(*n).or_default() += k);
        for n in 0..SONGS {
            let have: i64 = c.query_row("SELECT COUNT(*) FROM play_events WHERE track_id = ?1", [song(&c, n)], |r| r.get(0)).unwrap();
            assert_eq!(have as usize, plays.get(&n).copied().unwrap_or(0), "plays of {n}");
        }
        // The last like or unlike; of two between the same syncs, either.
        if !x.restored {
            let liked = Library::likes(&c).unwrap();
            for (n, by) in &x.likes {
                let last = by.iter().flatten().map(|l| l.0).max().unwrap();
                let may: Vec<bool> = by.iter().flatten().filter(|l| l.0 == last).map(|l| l.1).collect();
                let is = liked.contains(&song(&c, *n));
                assert!(may.contains(&is), "{n} is liked: {is}, but {by:?}");
            }
        }
        // Each song in a playlist once, unless someone took it out.
        let mut q = c.prepare("SELECT t.path FROM playlist_entries e JOIN tracks t ON t.id = e.track_id").unwrap();
        let mut times: BTreeMap<usize, usize> = BTreeMap::new();
        q.query_map([], |r| r.get::<_, String>(0)).unwrap().for_each(|p| *times.entry(number(&p.unwrap())).or_default() += 1);
        assert_eq!(count(&c, "playlist_entries") as usize, times.values().sum::<usize>(), "an entry without its song");
        for n in &x.added {
            let (have, gone) = (times.get(n).copied().unwrap_or(0), x.removed.contains(n));
            let second_copy = x.unknown || x.restored && x.renamed;
            assert!(have <= 1 || second_copy, "{n} is in playlists {have} times");
            assert!(have >= 1 || gone || x.dropped.contains(n), "{n} is lost");
            assert!(have == 0 || !gone || x.restored || x.unknown || x.dropped.contains(n), "{n} is back");
        }
        assert!(times.keys().all(|n| x.added.contains(n)));
        // The files say the same as the library, and lines by hand are still there.
        for (id, title) in playlists(&c) {
            let text = std::fs::read_to_string(self.w.lib.playlist_path(id).unwrap()).unwrap();
            let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
            assert_eq!(lines, entries(&c, id).iter().map(|e| e.location.as_str()).collect::<Vec<_>>(), "{title}");
        }
        let mut hidden = Vec::new();
        files_under(&self.w.tmp.path().join("Music"), "", &mut |name, _| {
            if name.contains(".vinile") {
                hidden.push(name);
            }
        });
        assert!(hidden.is_empty(), "{hidden:?} left behind");
    }
}

#[test]
fn random_lives() {
    let number = |v: &str| std::env::var(v).ok().and_then(|n| n.parse::<u64>().ok());
    let seeds: Vec<u64> = match (number("VINILE_SYNC_SEED"), number("VINILE_SYNC_RUNS")) {
        (Some(seed), _) => vec![seed],
        (None, runs) => (0..runs.unwrap_or(120)).map(|n| n + number("VINILE_SYNC_FROM").unwrap_or(0)).collect(),
    };
    let names: Vec<String> = (0..SONGS).map(|n| format!("s{n:02}.wav")).collect();
    let base = World::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let failed = std::cell::Cell::new(0);
    in_parallel("random_lives", &seeds, |&seed| {
        let mut life = Life::new(seed, &base);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| life.live()));
        // (All of them are run: how many fail, and how, says a lot.)
        result.is_err().then(|| {
            eprintln!("seed {seed}:\n  {}\n", life.log.join("\n  "));
            failed.set(failed.get() + 1);
            seed.to_string()
        })
    });
    assert_eq!(failed.get(), 0, "failed");
}
