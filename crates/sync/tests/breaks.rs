//! A sync that is cut off at any message, or a side that crashes at any step: both stay usable,
//! and the next sync ends as if nothing had happened.

mod common;

use common::*;
use vinile_library::mixes::ResumePoint;
use vinile_library::plays::PlayEvent;

type Do = fn(&World);

fn id(w: &World, song: &str) -> i64 {
    track(&w.p(), &format!("{song}.wav"))
}

fn on(w: &World, title: &str) -> i64 {
    playlist(&w.p(), title).unwrap()
}

/// One thing done on the phone each, and one on the computer.
const KINDS: [(&str, Do); 12] = [
    ("plays", |w| {
        for i in 0..3 {
            let context = Some(format!("playlist:{}", on(w, "Road")));
            w.phone.record_play(&PlayEvent { context, ..play(id(w, "a"), 100 + i) }).unwrap();
        }
    }),
    ("likes", |w| {
        w.phone.set_like(id(w, "a"), true).unwrap();
        w.phone.set_like(id(w, "b"), false).unwrap();
    }),
    ("moods and lyrics", |w| {
        w.phone.set_mood_exclusion(id(w, "a"), "happy", true).unwrap();
        w.phone.set_lyrics_offset(id(w, "a"), 250).unwrap();
    }),
    ("continue playing", |w| {
        let context = format!("playlist:{}", on(w, "Road"));
        let p = ResumePoint { context, track_id: id(w, "b"), position_ms: 9, finished: false, shuffled: false, heard: vec![id(w, "a")], updated_at_ms: 0 };
        w.phone.save_resume_point(&p).unwrap();
        w.phone.forget_resume_point(&format!("playlist:{}", on(w, "Gym"))).unwrap();
    }),
    ("made", |w| {
        let n = w.phone.create_playlist("New", &[id(w, "a"), id(w, "b")]).unwrap();
        w.phone.add_to_playlist(n, &[id(w, "a")], None).unwrap();
    }),
    ("added", |w| {
        w.phone.add_to_playlist(on(w, "Road"), &[id(w, "a"), id(w, "e")], None).unwrap();
        w.phone.add_to_playlist(on(w, "Road"), &[id(w, "a")], Some(0)).unwrap();
    }),
    ("taken out", |w| {
        w.phone.remove_from_playlist(on(w, "Road"), &[entry(&w.p(), on(w, "Road"), 0)]).unwrap();
        w.phone.remove_from_playlist(on(w, "Road"), &[entry(&w.p(), on(w, "Road"), 1)]).unwrap();
    }),
    ("moved", |w| w.phone.move_in_playlist(on(w, "Road"), &[entry(&w.p(), on(w, "Road"), 3)], 0).unwrap()),
    ("renamed", |w| {
        w.phone.rename_playlist(on(w, "Road"), "Trip").unwrap();
        w.phone.add_to_playlist(on(w, "Trip"), &[id(w, "e")], None).unwrap();
    }),
    ("deleted", |w| w.phone.delete_playlist(on(w, "Road")).unwrap()),
    ("brought back", |w| {
        w.phone.add_to_playlist(on(w, "Gym"), &[id(w, "e")], None).unwrap();
        w.phone.remove_from_playlist(on(w, "Gym"), &[entry(&w.p(), on(w, "Gym"), 0)]).unwrap();
        std::fs::remove_file(w.song("Gym.m3u8")).unwrap();
        w.scan();
    }),
    ("songs", |w| {
        std::fs::rename(w.song("a.wav"), w.song("z.wav")).unwrap();
        wav(&w.song("b.wav"), 90);
        wav(&w.song("new.wav"), 91);
        std::fs::remove_file(w.song("c.wav")).unwrap();
        w.scan();
    }),
];

fn start() -> World {
    let mut w = World::with(&["a.wav", "b.wav", "c.wav", "d.wav", "e.wav"]);
    let ids: Vec<i64> = ["a", "b", "c", "d"].map(|s| id(&w, s)).to_vec();
    w.lib.create_playlist("Road", &[ids[0], ids[1], ids[0], ids[3]]).unwrap();
    let gym = w.lib.create_playlist("Gym", &ids[1..3]).unwrap();
    w.lib.set_like(ids[1], true).unwrap();
    w.lib.record_play(&play(ids[2], 50)).unwrap();
    let p = ResumePoint { context: format!("playlist:{gym}"), track_id: ids[1], position_ms: 7, finished: false, shuffled: false, heard: vec![], updated_at_ms: now_ms() };
    w.lib.save_resume_point(&p).unwrap();
    w.sync_ok();
    w
}

/// Each kind by itself, and all of them together: what was there before, and how it has to end.
fn cases() -> Vec<(&'static str, World, Vec<String>, Vec<i64>)> {
    let base = start();
    let mut out = Vec::new();
    let mut add = |name, acts: Vec<Do>| {
        let w = base.copy();
        // Something of the computer's own, so there is always a library to send.
        w.lib.set_like(track(&w.c(), "d.wav"), true).unwrap();
        acts.iter().for_each(|f| f(&w));
        let mut done = w.copy();
        done.sync_ok();
        done.assert_same();
        let must = says(&done.c());
        out.push((name, w, must, done.ends.clone()));
    };
    for (name, f) in KINDS {
        add(name, vec![f]);
    }
    // ("renamed" and "deleted" are left out: the others need the playlist.)
    add("all", KINDS.iter().filter(|(n, _)| !["renamed", "deleted"].contains(n)).map(|(_, f)| *f).collect());
    out
}

fn finish(w: &mut World, what: &str, must: &[String]) {
    w.sync_ok();
    assert_eq!(says(&w.c()), must, "{what}");
    w.assert_same();
    assert!(!w.sync_ok().changes, "{what}: something came twice");
    let left: Vec<String> = [w.tmp.path().join("computer/cache"), w.tmp.path().join("phone")]
        .iter()
        .flat_map(|d| std::fs::read_dir(d).unwrap().flatten())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("vinile-phone") || n.contains("incoming"))
        .collect();
    assert!(left.is_empty(), "{what}: {left:?} left behind");
}

#[test]
fn cut_off_at_every_message() {
    let cases = cases();
    let mut all = Vec::new();
    for (i, (_, _, _, ends)) in cases.iter().enumerate() {
        let mut from = 0;
        for &end in ends {
            // Before the message, in its length, in the middle, just short of its end.
            all.extend([from, from + 2, (from + end) / 2, end - 1].map(|at| (i, at)));
            from = end;
        }
    }
    all.dedup();
    assert!(all.len() > 500, "{}", all.len());
    in_parallel("cut_off_at_every_message", &all, |&(i, at)| {
        let (name, w, must, _) = &cases[i];
        let mut w = w.copy();
        let shown = says(&w.p());
        let what = format!("{name}, cut after {at} bytes");
        let (c, p) = w.sync_until(at, false, None);
        // (Cut at the very end, one of them may already be done.)
        assert!(c.is_err() || p.is_err(), "{what}: nobody noticed");
        // Half of them go on as they are, half after a restart.
        if at % 2 == 0 {
            w.restart();
        }
        // The phone shows the library as it was with its own changes, or as it will be.
        let now = says(&w.p());
        assert!(now == shown || now == *must, "{what}: the phone shows {now:?}");
        finish(&mut w, &what, must);
        None
    });
}

#[test]
fn a_crash_at_every_step() {
    let cases = cases();
    let on_computer = ["changes written", "changes saved", "playlist written", "library sent"];
    let on_phone = ["library received", "library ready", "library in use", "song received", "song in place", "files done", "changes saved", "playlist written"];
    let mut all = Vec::new();
    for i in 0..cases.len() {
        for nth in 1..=8 {
            all.extend(on_computer.iter().map(|s| (i, true, *s, nth)));
            all.extend(on_phone.iter().map(|s| (i, false, *s, nth)));
        }
    }
    let reached = in_parallel("a_crash_at_every_step", &all, |&(i, computer, step, nth)| {
        let (name, w, must, _) = &cases[i];
        let mut w = w.copy();
        let halt = halt(step, nth);
        let failed = if computer {
            w.sync_until(WHOLE, false, Some(halt)).0.is_err()
        } else {
            w.restart_phone(Some(halt));
            w.sync().1.is_err()
        };
        failed.then(|| {
            w.restart();
            finish(&mut w, &format!("{name}, crash at {step} {nth}"), must);
            format!("{computer} {step}")
        })
    });
    if is_part() {
        return;
    }
    for (computer, step) in on_computer.iter().map(|s| (true, *s)).chain(on_phone[..6].iter().map(|s| (false, *s))) {
        assert!(reached.contains(&format!("{computer} {step}")), "never got to {step}");
    }
}

#[test]
fn a_crash_while_something_is_done_on_the_phone() {
    let base = start();
    for (name, f) in &KINDS[..11] {
        let done = base.copy();
        f(&done);
        let must = says(&done.p());
        for step in ["change kept", "changes written", "changes saved", "playlist written"] {
            for nth in 1..=3 {
                let mut w = base.copy();
                w.restart_phone(Some(halt(step, nth)));
                let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&w))).is_err();
                if !crashed {
                    continue;
                }
                w.restart();
                // What was being done is there after the restart; what came after it, done then.
                assert!(says(&w.p()).len() + 3 >= must.len());
                w.sync_ok();
                w.assert_same();
                if nth == 1 && *name == "moved" {
                    assert_eq!(says(&w.c()), must, "{name}, crash at {step}");
                }
            }
        }
    }
}
