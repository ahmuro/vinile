//! Each rule of the sync, one at a time.

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use vinile_library::edit::EditError;
use vinile_library::mixes::ResumePoint;
use vinile_sync::phone::Song;
use vinile_sync::{Selection, computer};

const ABC: [&str; 6] = ["a.wav", "b.wav", "c.wav", "d.wav", "e.wav", "f.wav"];

fn pause() {
    std::thread::sleep(Duration::from_millis(25));
}

#[test]
fn the_first_sync_brings_everything_and_the_next_nothing() {
    let mut w = World::empty();
    for (i, s) in ["a.wav", "Artist/Album/b.wav", "Ünïcode – ñ.wav"].iter().enumerate() {
        wav(&w.song(s), i as u32 + 1);
    }
    w.scan();
    let a = track(&w.c(), "a.wav");
    w.lib.record_play(&play(a, 1_000)).unwrap();
    w.lib.set_like(a, true).unwrap();
    w.lib.create_playlist("Road", &[a]).unwrap();
    w.pair();
    assert!(w.phone.library().is_none());
    assert!(w.phone.set_like(a, true).is_err(), "nothing to like yet");
    let o = w.sync_ok();
    assert_eq!((o.files.copied, o.changes), (3, false));
    w.assert_same();
    assert!(matches!(w.phone.song(a).unwrap(), Song::Here(p) if p.ends_with("a.wav")));
    let first = w.sent;
    let o = w.sync_ok();
    assert_eq!((o.files.copied, o.changes), (0, false));
    assert!(w.sent < 2_000 && first > 50_000, "{} bytes, after {first}", w.sent);
}

#[test]
fn what_stays_on_the_computer() {
    let w = World::with(&ABC);
    let c = w.p();
    assert_eq!(count(&c, "scrobbles"), 0);
    let (n, name): (i64, String) = c.query_row("SELECT COUNT(*), name || selection || told || address FROM devices", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((n, name.as_str()), (1, ""));
    drop(c);
    // Not even in the parts of the file nothing uses any more.
    let w2 = World::empty();
    wav(&w2.song("a.wav"), 1);
    w2.scan();
    w2.pair();
    w2.computer(None).add_device("another", "Someone elses phone").unwrap();
    w2.lib
        .in_transaction(|tx| {
            tx.execute("INSERT INTO scrobbles(artist, title, album, album_artist, timestamp) VALUES ('Waiting scrobble', '', '', '', 1)", [])?;
            Ok(())
        })
        .unwrap();
    let mut w2 = w2;
    w2.sync_ok();
    let bytes = std::fs::read(w2.phone.library().unwrap().paths().db()).unwrap();
    for secret in ["Waiting scrobble", "Someone elses phone", "Poco"] {
        assert!(!bytes.windows(secret.len()).any(|b| b == secret.as_bytes()), "{secret} is in it");
    }
}

#[test]
fn plays_add_up_and_are_never_scrobbled_twice() {
    let mut w = World::with(&ABC);
    let a = track(&w.p(), "a.wav");
    w.phone.record_play(&play(a, 5_000)).unwrap();
    w.phone.record_play(&play(a, 6_000)).unwrap();
    assert_eq!(count(&w.p(), "play_events"), 2, "shown at once");
    w.lib.record_play(&play(a, 7_000)).unwrap();
    let o = w.sync_ok();
    assert!(o.changes);
    assert_eq!(count(&w.c(), "play_events"), 3);
    assert_eq!(count(&w.c(), "scrobbles"), 0);
    w.assert_same();
    assert!(!w.sync_ok().changes);
    assert_eq!(count(&w.c(), "play_events"), 3);
    // Each keeps its own time, however close they are.
    (0..200).for_each(|i| w.phone.record_play(&play(a, 8_000 + i)).unwrap());
    assert_eq!(count(&w.p(), "play_events"), 203);
    w.sync_ok();
    assert_eq!(count(&w.c(), "play_events"), 203);
}

#[test]
fn the_latest_like_wins_whatever_the_clocks_say() {
    for skew in [0, 86_400_000 * 3, -86_400_000 * 3] {
        let mut w = World::with(&ABC);
        w.skew.store(skew, Ordering::SeqCst);
        w.sync_ok(); // The phone learns how far off it is.
        let ids: Vec<i64> = ABC.iter().map(|p| track(&w.c(), p)).collect();
        // a: liked there, then here taken away again. b: the other way round.
        w.phone.set_like(ids[0], true).unwrap();
        w.lib.set_like(ids[1], true).unwrap();
        pause();
        w.lib.set_like(ids[0], true).unwrap();
        w.lib.set_like(ids[0], false).unwrap();
        w.sync_ok();
        assert_eq!(rows(&w.c(), "likes", "1").len(), 1, "skew {skew}");
        w.assert_same();
        pause();
        w.phone.set_like(ids[1], false).unwrap();
        w.sync_ok();
        assert_eq!(count(&w.c(), "likes"), 0, "skew {skew}");
        // c: both, the phone last.
        w.lib.set_like(ids[2], true).unwrap();
        w.lib.set_like(ids[2], false).unwrap();
        pause();
        w.phone.set_like(ids[2], true).unwrap();
        w.sync_ok();
        assert_eq!(count(&w.c(), "likes"), 1, "skew {skew}");
        w.assert_same();
    }
}

#[test]
fn a_clock_that_jumps_back_does_not_undo_what_came_after() {
    let mut w = World::with(&ABC);
    let a = track(&w.c(), "a.wav");
    w.lib.set_like(a, true).unwrap();
    w.sync_ok();
    w.skew.store(-3_600_000, Ordering::SeqCst); // since the last sync
    w.phone.set_like(a, false).unwrap();
    assert_eq!(count(&w.p(), "likes"), 0, "the tap does something");
    w.sync_ok();
    assert_eq!(count(&w.c(), "likes"), 0);
    w.assert_same();
}

#[test]
fn moods_lyrics_timing_and_continue_playing_go_back() {
    let mut w = World::with(&ABC);
    let (a, b) = (track(&w.p(), "a.wav"), track(&w.p(), "b.wav"));
    w.lib.create_playlist("Road", &[a, b]).unwrap();
    w.lib.set_lyrics_offset(b, 100).unwrap();
    w.sync_ok();
    let road = format!("playlist:{}", playlist(&w.p(), "Road").unwrap());
    w.phone.set_mood_exclusion(a, "happy", true).unwrap();
    w.phone.set_lyrics_offset(a, -300).unwrap();
    w.phone.set_lyrics_offset(b, 0).unwrap();
    let point = ResumePoint { context: road.clone(), track_id: b, position_ms: 61_000, finished: false, shuffled: true, heard: vec![a, b], updated_at_ms: 0 };
    w.phone.save_resume_point(&point).unwrap();
    w.sync_ok();
    w.assert_same();
    let c = w.c();
    assert_eq!(count(&c, "mood_exclusions"), 1);
    assert_eq!(rows(&c, "lyrics_offsets", "1").len(), 1);
    let got = vinile_library::Library::resume_point(&c, &road).unwrap().unwrap();
    assert!(got.updated_at_ms > 0);
    assert_eq!(ResumePoint { updated_at_ms: 0, ..got }, point);
    // Later on the computer: that is where it goes on. Then the phone hears it to its end.
    w.lib.save_resume_point(&ResumePoint { position_ms: 99, updated_at_ms: now_ms() + 1, ..point.clone() }).unwrap();
    w.sync_ok();
    assert_eq!(vinile_library::Library::resume_point(&w.p(), &road).unwrap().unwrap().position_ms, 99);
    w.phone.forget_resume_point(&road).unwrap();
    w.sync_ok();
    assert_eq!(count(&w.c(), "resume"), 0);
    w.assert_same();
}

#[test]
fn contexts_follow_what_they_name() {
    let mut w = World::with(&ABC);
    let a = track(&w.p(), "a.wav");
    let id = w.phone.create_playlist("Mine", &[a]).unwrap();
    let e = vinile_library::plays::PlayEvent { context: Some(format!("playlist:{id}")), ..play(a, 1) };
    w.phone.record_play(&e).unwrap();
    // The computer gives that number to another playlist first.
    w.lib.create_playlist("Other", &[a]).unwrap();
    w.sync_ok();
    let c = w.c();
    let mine = playlist(&c, "Mine").unwrap();
    assert_ne!(mine, id);
    assert_eq!(c.query_row("SELECT context FROM play_events", [], |r| r.get::<_, String>(0)).unwrap(), format!("playlist:{mine}"));
    w.assert_same();
}

#[test]
fn playlist_edits_from_both_sides_add_up() {
    let mut w = World::with(&ABC);
    let id = |p: &str| track(&w.c(), &format!("{p}.wav"));
    let (a, b, c, d, e, f) = (id("a"), id("b"), id("c"), id("d"), id("e"), id("f"));
    let road = w.lib.create_playlist("Road", &[a, b, c]).unwrap();
    w.sync_ok();
    // The phone: d at the end, b out, c first. The computer: e in front, f at the end.
    w.phone.add_to_playlist(road, &[d], None).unwrap();
    w.phone.remove_from_playlist(road, &[entry(&w.p(), road, 1)]).unwrap();
    w.phone.move_in_playlist(road, &[entry(&w.p(), road, 1)], 0).unwrap();
    assert_eq!(list(&w.p(), "Road"), "c a d");
    w.lib.add_to_playlist(road, &[e], Some(0)).unwrap();
    w.lib.add_to_playlist(road, &[f], None).unwrap();
    w.sync_ok();
    assert_eq!(list(&w.c(), "Road"), "e c a f d");
    w.assert_same();
    // The file is what counts.
    let file = std::fs::read_to_string(w.song("Road.m3u8")).unwrap();
    assert!(file.starts_with("#EXTM3U\n#PLAYLIST:Road\n"), "{file}");
    assert_eq!(file.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>(), ["e.wav", "c.wav", "a.wav", "f.wav", "d.wav"]);
    assert_eq!(file.matches("#EXTINF").count(), 5);
}

#[test]
fn the_same_done_on_both_sides_is_done_once() {
    let mut w = World::with(&ABC);
    let id = |p: &str| track(&w.c(), &format!("{p}.wav"));
    let (a, b, c, d) = (id("a"), id("b"), id("c"), id("d"));
    let road = w.lib.create_playlist("Road", &[a, b, a, c]).unwrap();
    w.sync_ok();
    // Both add d, and both take out one of the two a's.
    w.phone.add_to_playlist(road, &[d], None).unwrap();
    w.phone.remove_from_playlist(road, &[entry(&w.p(), road, 2)]).unwrap();
    w.lib.add_to_playlist(road, &[d], None).unwrap();
    w.lib.remove_from_playlist(road, &[entry(&w.c(), road, 2)]).unwrap();
    w.sync_ok();
    assert_eq!(list(&w.c(), "Road"), "a b c d");
    w.assert_same();
    // But adding a song twice on purpose is possible.
    w.phone.add_to_playlist(road, &[d, d], Some(0)).unwrap();
    w.sync_ok();
    assert_eq!(list(&w.c(), "Road"), "d d a b c d");
    w.assert_same();
}

#[test]
fn both_move_the_same_song_the_phones_is_last() {
    let mut w = World::with(&ABC);
    let ids: Vec<i64> = ABC[..4].iter().map(|p| track(&w.c(), p)).collect();
    let road = w.lib.create_playlist("Road", &ids).unwrap();
    w.sync_ok();
    w.phone.move_in_playlist(road, &[entry(&w.p(), road, 0)], 4).unwrap();
    w.lib.move_in_playlist(road, &[entry(&w.c(), road, 0)], 2).unwrap();
    w.sync_ok();
    assert_eq!(list(&w.c(), "Road"), "b c d a");
    w.assert_same();
}

#[test]
fn playlists_made_renamed_and_deleted_on_the_phone() {
    let mut w = World::with(&ABC);
    let (a, b) = (track(&w.p(), "a.wav"), track(&w.p(), "b.wav"));
    let mine = w.phone.create_playlist("Mine", &[a]).unwrap();
    assert!(matches!(w.phone.create_playlist("Mine", &[]).unwrap_err().downcast_ref(), Some(EditError::Exists(_))));
    assert!(w.phone.create_playlist(" / ", &[]).is_ok(), "a name like the desktop makes it");
    w.phone.add_to_playlist(mine, &[b], None).unwrap();
    w.sync_ok();
    assert_eq!(list(&w.c(), "Mine"), "a b");
    w.assert_same();
    let uid = |c: &rusqlite::Connection, t: &str| c.query_row("SELECT uid FROM playlists WHERE title = ?1", [t], |r| r.get::<_, String>(0)).unwrap();
    let before = uid(&w.c(), "Mine");
    let mine = playlist(&w.p(), "Mine").unwrap();
    w.phone.rename_playlist(mine, "Yours").unwrap();
    w.sync_ok();
    assert!(w.song("Yours.m3u8").is_file() && !w.song("Mine.m3u8").exists());
    assert_eq!(uid(&w.c(), "Yours"), before);
    w.assert_same();
    w.phone.delete_playlist(playlist(&w.p(), "Yours").unwrap()).unwrap();
    w.sync_ok();
    assert!(!w.song("Yours.m3u8").exists());
    assert_eq!(w.trashed(), 1, "in the trash, not gone for good");
    w.assert_same();
}

#[test]
fn a_deleted_playlist_edited_on_the_other_side_stays() {
    let mut w = World::with(&ABC);
    let ids: Vec<i64> = ABC.iter().map(|p| track(&w.c(), p)).collect();
    for t in ["One", "Two", "Three", "Four"] {
        w.lib.create_playlist(t, &ids[..3]).unwrap();
    }
    w.sync_ok();
    let on = |c: &rusqlite::Connection, t: &str| playlist(c, t).unwrap();
    // Deleted there, edited here: stays. Deleted here, edited there: comes back.
    w.phone.delete_playlist(on(&w.p(), "One")).unwrap();
    w.lib.add_to_playlist(on(&w.c(), "One"), &ids[3..4], None).unwrap();
    std::fs::remove_file(w.song("Two.m3u8")).unwrap();
    w.scan();
    w.phone.add_to_playlist(on(&w.p(), "Two"), &ids[4..5], Some(1)).unwrap();
    w.phone.remove_from_playlist(on(&w.p(), "Two"), &[entry(&w.p(), on(&w.p(), "Two"), 0)]).unwrap();
    // Deleted there after an edit there: nothing new for it to stay for. Deleted on both.
    w.phone.add_to_playlist(on(&w.p(), "Three"), &ids[5..6], None).unwrap();
    w.phone.delete_playlist(on(&w.p(), "Three")).unwrap();
    std::fs::remove_file(w.song("Four.m3u8")).unwrap();
    w.scan();
    w.phone.delete_playlist(on(&w.p(), "Four")).unwrap();
    w.sync_ok();
    assert_eq!(titles(&w.c()), ["One", "Two"]);
    assert_eq!((list(&w.c(), "One"), list(&w.c(), "Two")), ("a b c d".into(), "e b c".into()));
    w.assert_same();
}

#[test]
fn there_are_never_two_of_the_same_playlist() {
    let mut w = World::with(&ABC);
    let ids: Vec<i64> = ABC.iter().map(|p| track(&w.c(), p)).collect();
    // Made on both sides with the same name.
    w.lib.create_playlist("Gym", &ids[..2]).unwrap();
    let gym = w.phone.create_playlist("Gym", &ids[1..3]).unwrap();
    w.phone.add_to_playlist(gym, &ids[3..4], None).unwrap();
    w.sync_ok();
    assert_eq!((titles(&w.c()), list(&w.c(), "Gym")), (vec!["Gym".to_string()], "a b c d".into()));
    w.assert_same();
    // Its file renamed by another program while the phone edits it.
    let gym = playlist(&w.p(), "Gym").unwrap();
    w.phone.add_to_playlist(gym, &ids[4..5], None).unwrap();
    std::fs::rename(w.song("Gym.m3u8"), w.song("Training.m3u8")).unwrap();
    w.scan();
    w.sync_ok();
    assert_eq!(count(&w.c(), "playlists"), 1);
    assert_eq!(w.c().query_row("SELECT path FROM playlists", [], |r| r.get::<_, String>(0)).unwrap(), "Training.m3u8");
    assert_eq!(list(&w.c(), "Gym"), "a b c d e");
    w.assert_same();
}

#[test]
fn a_name_taken_by_another_playlist_gets_a_number() {
    let mut w = World::with(&ABC);
    let ids: Vec<i64> = ABC.iter().map(|p| track(&w.c(), p)).collect();
    w.lib.create_playlist("Old", &ids[..1]).unwrap();
    w.sync_ok();
    w.phone.rename_playlist(playlist(&w.p(), "Old").unwrap(), "New").unwrap();
    w.lib.create_playlist("New", &ids[1..2]).unwrap();
    w.sync_ok();
    assert_eq!(titles(&w.c()), ["New", "New (2)"]);
    assert_eq!((list(&w.c(), "New"), list(&w.c(), "New (2)")), ("b".into(), "a".into()));
    w.assert_same();
}

#[test]
fn a_song_renamed_or_replaced_meanwhile_is_still_the_same() {
    let mut w = World::with(&ABC);
    let ids: Vec<i64> = ABC.iter().map(|p| track(&w.c(), p)).collect();
    let road = w.lib.create_playlist("Road", &ids[..3]).unwrap();
    w.sync_ok();
    // On the phone: b out of the playlist, b liked, b played, b at the end again.
    w.phone.remove_from_playlist(road, &[entry(&w.p(), road, 1)]).unwrap();
    w.phone.set_like(ids[1], true).unwrap();
    w.phone.record_play(&play(ids[1], 77)).unwrap();
    w.phone.add_to_playlist(road, &[ids[1]], None).unwrap();
    std::fs::rename(w.song("b.wav"), w.song("B side.wav")).unwrap();
    w.scan();
    assert_eq!(list(&w.c(), "Road"), "a B side c");
    w.sync_ok();
    assert_eq!(list(&w.c(), "Road"), "a c B side");
    assert_eq!(track(&w.c(), "B side.wav"), ids[1]);
    assert_eq!((count(&w.c(), "likes"), count(&w.c(), "play_events")), (1, 1));
    w.assert_same();
}

#[test]
fn a_playlist_that_cannot_be_written_does_not_hold_up_the_rest() {
    use std::os::unix::fs::PermissionsExt;
    let mut w = World::with(&ABC);
    let a = track(&w.c(), "a.wav");
    let allow = |w: &World, mode| std::fs::set_permissions(w.tmp.path().join("Music"), std::fs::Permissions::from_mode(mode)).unwrap();
    w.phone.create_playlist("Mine", &[a]).unwrap();
    w.phone.record_play(&play(a, 1)).unwrap();
    allow(&w, 0o555);
    let o = w.sync_ok();
    allow(&w, 0o755);
    assert_eq!((o.problems.len(), count(&w.c(), "play_events"), titles(&w.c()).len()), (1, 1, 0));
    let o = w.sync_ok();
    assert!(o.problems.is_empty());
    assert_eq!(list(&w.c(), "Mine"), "a");
    w.assert_same();
}

#[test]
fn many_songs_gone_at_once_is_asked_about() {
    let names: Vec<String> = (0..25).map(|i| format!("{i:02}.wav")).collect();
    let mut w = World::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let keep = track(&w.c(), "24.wav");
    for n in &names[..20] {
        std::fs::remove_file(w.song(n)).unwrap();
    }
    let all = w.copy();
    w.scan();
    assert!(w.sync_ok().held.is_none(), "20 is an album or so");
    w.assert_same();
    assert_eq!(w.songs_on_phone().len(), 5);

    // One more than that.
    let mut w = all;
    std::fs::remove_file(w.song("20.wav")).unwrap();
    w.scan();
    w.phone.set_like(keep, true).unwrap();
    for _ in 0..2 {
        let held = w.sync_ok().held.unwrap();
        assert_eq!((held.songs, held.of, held.folder), (21, 25, false));
        assert_eq!(w.songs_on_phone().len(), 25, "nothing is deleted");
        assert_eq!(w.p().query_row("SELECT COUNT(*) FROM tracks WHERE missing_since IS NULL", [], |r| r.get::<_, i64>(0)).unwrap(), 25);
        assert_eq!(count(&w.c(), "likes"), 1, "but what the phone did is taken in");
    }
    w.phone.set_like(keep, false).unwrap();
    let (o, _) = w.sync_until(WHOLE, true, None);
    assert!(o.unwrap().held.is_none());
    assert_eq!((w.songs_on_phone().len(), count(&w.c(), "likes")), (4, 0));
    w.assert_same();
    assert!(w.sync_ok().held.is_none(), "asked once");
}

#[test]
fn a_music_folder_that_is_not_there_is_asked_about() {
    for scanned in [false, true] {
        let mut w = World::with(&ABC);
        let aside = w.tmp.path().join("aside");
        std::fs::rename(w.tmp.path().join("Music"), &aside).unwrap();
        std::fs::create_dir(w.tmp.path().join("Music")).unwrap(); // where the disk would be mounted
        if scanned {
            w.scan();
        }
        let held = w.sync_ok().held.unwrap();
        assert!(held.folder);
        assert_eq!(w.songs_on_phone().len(), 6);
        std::fs::remove_dir(w.tmp.path().join("Music")).unwrap();
        std::fs::rename(&aside, w.tmp.path().join("Music")).unwrap();
        w.scan();
        assert!(w.sync_ok().held.is_none());
        w.assert_same();
    }
}

#[test]
fn a_song_deleted_on_the_phone_stays_away_until_asked_for() {
    let mut w = World::with(&ABC);
    let (a, b) = (track(&w.p(), "a.wav"), track(&w.p(), "b.wav"));
    std::fs::remove_file(w.tmp.path().join("PhoneMusic/a.wav")).unwrap();
    std::fs::remove_file(w.tmp.path().join("PhoneMusic/b.wav")).unwrap();
    assert_eq!(w.phone.song(a).unwrap(), Song::Missing);
    let o = w.sync_ok();
    assert_eq!((o.files.copied, o.files.missing), (0, 2));
    assert!(w.song("a.wav").is_file() && !o.changes, "the computer isn't told");
    assert_eq!((w.phone.missing().unwrap(), w.phone.stored().unwrap().0), (vec![a, b], ABC.len() - 2));
    // Not even when the computer's changes or moves.
    std::fs::rename(w.song("b.wav"), w.song("bb.wav")).unwrap();
    wav(&w.song("a.wav"), 99);
    w.scan();
    let o = w.sync_ok();
    assert_eq!((o.files.copied, o.files.missing), (0, 2));
    assert_eq!((w.phone.song(a).unwrap(), w.phone.song(b).unwrap()), (Song::Missing, Song::Missing));
    w.phone.copy_again(&w.phone.missing().unwrap()).unwrap();
    assert_eq!(w.sync_ok().files.copied, 2);
    assert!(w.phone.missing().unwrap().is_empty());
    w.assert_same();
}

#[test]
fn songs_follow_the_computer() {
    let mut w = World::with(&ABC);
    std::fs::rename(w.song("a.wav"), w.song("z.wav")).unwrap(); // renamed
    wav(&w.song("b.wav"), 50); // another version
    std::fs::remove_file(w.song("c.wav")).unwrap(); // gone
    wav(&w.song("New/g.wav"), 51); // new
    w.scan();
    let o = w.sync_ok();
    assert_eq!((o.files.renamed, o.files.copied, o.files.removed), (1, 2, 1));
    w.assert_same();
    // Back to a few: a playlist and an album's worth of nothing else.
    let d = track(&w.c(), "d.wav");
    let road = w.lib.create_playlist("Road", &[d]).unwrap();
    w.lib.set_like(track(&w.c(), "e.wav"), true).unwrap();
    let uid: String = w.c().query_row("SELECT uid FROM playlists WHERE id = ?1", [road], |r| r.get(0)).unwrap();
    w.computer(None).select(&w.device, &Selection { liked: true, playlists: vec![uid], ..Default::default() }).unwrap();
    w.sync_ok();
    assert_eq!(w.songs_on_phone().into_keys().collect::<Vec<_>>(), ["d.wav", "e.wav"]);
    assert_eq!(w.phone.song(track(&w.p(), "f.wav")).unwrap(), Song::NotCopied);
    assert_eq!(count(&w.p(), "tracks"), 7, "the library is whole either way");
}

#[test]
fn a_file_vinile_did_not_put_there_is_left_alone() {
    let mut w = World::empty();
    wav(&w.song("a.wav"), 1);
    wav(&w.song("Same.wav"), 2);
    wav(&w.song("same.wav"), 3);
    wav(&w.song("What?.wav"), 4);
    w.scan();
    w.pair();
    std::fs::write(w.tmp.path().join("PhoneMusic/a.wav"), b"someone else's").unwrap();
    std::fs::write(w.tmp.path().join("PhoneMusic/.vinile-part 00.wav"), b"cut off").unwrap();
    w.sync_ok();
    let have = w.songs_on_phone();
    assert_eq!(have["a.wav"], b"someone else's");
    assert_eq!(have["a (2).wav"], std::fs::read(w.song("a.wav")).unwrap());
    assert_eq!(have["What_.wav"], std::fs::read(w.song("What?.wav")).unwrap());
    assert_eq!(have.len(), 5, "{:?}", have.keys());
    let names: std::collections::HashSet<String> = have.keys().map(|k| k.to_lowercase()).collect();
    assert_eq!(names.len(), 5, "names that differ only in case are one file on a phone");
    let id = track(&w.p(), "a.wav");
    assert!(matches!(w.phone.song(id).unwrap(), Song::Here(p) if p.ends_with("a (2).wav")));
    // And it stays when its namesake goes.
    std::fs::remove_file(w.song("a.wav")).unwrap();
    w.scan();
    w.sync_ok();
    assert_eq!(w.songs_on_phone()["a.wav"], b"someone else's");
    assert_eq!(w.songs_on_phone().len(), 4);
}

#[test]
fn without_space_nothing_is_lost() {
    let mut w = World::with(&ABC);
    wav(&w.song("g.wav"), 60);
    std::fs::remove_file(w.song("a.wav")).unwrap();
    w.scan();
    let song = std::fs::metadata(w.song("g.wav")).unwrap().len() as i64;
    // Not enough even after a goes.
    w.free.store(1_000_000_000 - 10, Ordering::SeqCst);
    let o = w.sync_ok();
    assert_eq!(o.files.no_space, Some((1_000_000_000 + song as u64, 1_000_000_000 - 10)));
    assert_eq!(w.songs_on_phone().len(), 6);
    assert!(w.p().query_row("SELECT 1 FROM tracks WHERE path = 'g.wav'", [], |_| Ok(())).is_ok(), "the library is there");
    // Enough once a is gone.
    w.free.store(1_000_000_000, Ordering::SeqCst);
    let o = w.sync_ok();
    assert_eq!((o.files.removed, o.files.copied, o.files.no_space), (1, 1, None));
    w.assert_same();
}

#[test]
fn a_phone_follows_one_computer() {
    let mut w = World::with(&ABC);
    let id = std::mem::replace(&mut w.device, "another phone".into());
    let (c, _) = w.sync();
    assert!(c.unwrap_err().to_string().contains("isn't paired"));
    w.device = id;
    let other = World::with(&["x.wav"]);
    w.phone = other.phone.clone();
    let (c, _) = w.sync();
    assert!(c.unwrap_err().to_string().contains("isn't the one that was paired"));
}

#[test]
fn a_computer_restored_from_a_backup_gets_everything_again() {
    let mut w = World::with(&ABC);
    let ids: Vec<i64> = ABC.iter().map(|p| track(&w.c(), p)).collect();
    let road = w.lib.create_playlist("Road", &ids[..3]).unwrap();
    w.sync_ok();
    let old = std::fs::read(w.phone.library().unwrap().paths().db()).unwrap(); // as good as a backup
    w.phone.record_play(&play(ids[0], 11)).unwrap();
    w.phone.set_like(ids[0], true).unwrap();
    w.phone.add_to_playlist(road, &ids[3..4], None).unwrap();
    w.phone.remove_from_playlist(road, &[entry(&w.p(), road, 0)]).unwrap();
    w.phone.create_playlist("Mine", &ids[..1]).unwrap();
    w.sync_ok();
    w.phone.record_play(&play(ids[1], 12)).unwrap();
    // The library of before all that, with the files of now. (And a put back: it stays.)
    w.lib.add_to_playlist(road, &ids[..1], None).unwrap();
    let db = w.lib.paths().db();
    w.lib = World::empty().lib;
    for f in ["library.db-wal", "library.db-shm"] {
        let _ = std::fs::remove_file(db.with_file_name(f));
    }
    std::fs::write(&db, old).unwrap();
    w.restart();
    w.pair();
    assert_eq!((count(&w.c(), "play_events"), count(&w.c(), "likes")), (0, 0));
    w.sync_ok();
    assert_eq!((count(&w.c(), "play_events"), count(&w.c(), "likes")), (2, 1));
    assert_eq!((list(&w.c(), "Road"), list(&w.c(), "Mine")), ("b c d a".into(), "a".into()));
    assert_eq!(titles(&w.c()), ["Mine", "Road"]);
    w.assert_same();
}

#[test]
fn changes_to_a_song_that_is_not_there_yet_wait_for_it() {
    let mut w = World::with(&ABC);
    let (a, f) = (track(&w.c(), "a.wav"), track(&w.c(), "f.wav"));
    let road = w.lib.create_playlist("Road", &[a]).unwrap();
    w.sync_ok();
    w.phone.record_play(&play(f, 5)).unwrap();
    w.phone.set_like(f, true).unwrap();
    w.phone.add_to_playlist(road, &[f], None).unwrap();
    // The computer starts again with an empty library, and hasn't found f yet.
    let paths = w.lib.paths().clone();
    w.lib = World::empty().lib;
    std::fs::remove_dir_all(&paths.data).unwrap();
    std::fs::rename(w.song("f.wav"), w.tmp.path().join("f.wav")).unwrap();
    w.restart();
    w.pair();
    w.sync_ok();
    assert_eq!((count(&w.c(), "play_events"), count(&w.c(), "likes"), list(&w.c(), "Road")), (0, 0, "a".into()));
    std::fs::rename(w.tmp.path().join("f.wav"), w.song("f.wav")).unwrap();
    w.scan();
    w.sync_ok();
    assert_eq!((count(&w.c(), "play_events"), count(&w.c(), "likes"), list(&w.c(), "Road")), (1, 1, "a f".into()));
    assert_eq!(count(&w.c(), "device_waiting"), 0);
    w.assert_same();
}

#[test]
fn what_is_done_during_a_sync_is_not_lost() {
    let mut w = World::with(&ABC);
    let ids: Vec<i64> = ABC.iter().map(|p| track(&w.c(), p)).collect();
    let road = w.lib.create_playlist("Road", &ids[..1]).unwrap();
    w.sync_ok();
    for round in 0..15 {
        let phone = w.phone.clone();
        let (at, t) = (round * 100, ids[1 + round as usize % 5]);
        let busy = std::thread::spawn(move || {
            for i in 0..20 {
                phone.record_play(&play(t, (at + i) * 1_000)).unwrap(); // (the clocks are compared anew each time)
            }
            phone.add_to_playlist(road, &[t], None).unwrap();
        });
        w.lib.record_play(&play(ids[0], 1_000_000 + round)).unwrap(); // so there is a library to send
        w.sync_ok();
        busy.join().unwrap();
        assert_eq!(count(&w.p(), "play_events"), (round + 1) * 21, "shown all along");
    }
    w.sync_ok();
    assert_eq!(count(&w.c(), "play_events"), 15 * 21);
    assert_eq!(list(&w.c(), "Road").split(' ').count(), 16);
    w.assert_same();
}

#[test]
fn a_restored_computer_knows_a_playlist_by_the_name_it_had() {
    let mut w = World::with(&ABC);
    let ids: Vec<i64> = ABC.iter().map(|p| track(&w.c(), p)).collect();
    let old = std::fs::read(w.phone.library().unwrap().paths().db()).unwrap(); // no playlists yet
    let mine = w.phone.create_playlist("Mine", &ids[..2]).unwrap();
    w.sync_ok();
    w.phone.rename_playlist(mine, "Trip").unwrap();
    w.sync_ok();
    // Renamed again, and the computer hasn't heard of it when it is put back.
    w.phone.add_to_playlist(mine, &ids[2..3], None).unwrap();
    w.phone.rename_playlist(mine, "Holiday").unwrap();
    let db = w.lib.paths().db();
    w.lib = World::empty().lib;
    for f in ["library.db-wal", "library.db-shm"] {
        let _ = std::fs::remove_file(db.with_file_name(f));
    }
    std::fs::write(&db, old).unwrap();
    w.restart();
    w.pair();
    w.sync_ok();
    assert_eq!((titles(&w.c()), list(&w.c(), "Holiday")), (vec!["Holiday".to_string()], "a b c".into()));
    w.assert_same();
}

#[test]
fn nothing_new_sends_nothing_however_much_the_computer_notes_for_itself() {
    let mut w = World::with(&ABC);
    let small = w.sent;
    let many = (0..3_000).map(|n| format!("an album that isn't here {n}")).collect();
    w.computer(None).select(&w.device, &Selection { everything: true, albums: many, ..Default::default() }).unwrap();
    w.sync_ok();
    assert!(w.sent < 2_000 && small > 50_000, "{} bytes", w.sent);
}

#[test]
fn what_there_is_to_choose_is_what_gets_copied() {
    let w = World::with(&["One/Blue/a.wav", "One/Blue/b.wav", "Two/Red/c.wav"]);
    let c = w.c();
    let id = |p: &str| track(&c, p);
    w.lib.create_playlist("Road", &[id("One/Blue/a.wav"), id("Two/Red/c.wav"), id("One/Blue/a.wav")]).unwrap();
    w.lib.create_playlist("Empty", &[]).unwrap();
    let size = |p: &str| w.song(p).metadata().unwrap().len();
    let lists = computer::playlists(&c).unwrap();
    let road = &lists[1];
    assert_eq!((lists[0].name.as_str(), lists[0].songs, lists[0].bytes), ("Empty", 0, 0));
    assert_eq!((road.name.as_str(), road.songs, road.bytes), ("Road", 2, size("One/Blue/a.wav") + size("Two/Red/c.wav")));
    // (The made-up songs have no tags: one of an artist, and another on an album of theirs.)
    let (a, c2) = (id("One/Blue/a.wav"), id("Two/Red/c.wav"));
    w.lib
        .in_transaction(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO artists(id, name, norm) VALUES (900, 'Ana', 'ana'), (901, 'Gone', 'gone');
                 INSERT INTO albums(id, key, title, artist_id, artist_display) VALUES (900, 'k', 'Red', 900, 'Ana');
                 INSERT INTO track_artists(track_id, artist_id, position) VALUES ({a}, 900, 0);
                 UPDATE tracks SET album_id = 900 WHERE id = {c2};"
            ))?;
            Ok(())
        })
        .unwrap();
    // Each alone is as big as it says.
    let sets = lists.iter().map(|l| (l, Selection { playlists: vec![l.key.clone()], ..Default::default() }));
    let (artists, albums) = (computer::artists(&c).unwrap(), computer::albums(&c).unwrap());
    let ana = artists.iter().find(|a| a.key == "ana").unwrap();
    assert_eq!((ana.name.as_str(), ana.songs), ("Ana", 2));
    assert!(!artists.iter().any(|a| a.key == "gone"), "nothing to copy of them");
    assert!(albums.iter().any(|b| (b.key.as_str(), b.by.as_str(), b.songs) == ("k", "Ana", 1)));
    let sets = sets.chain(artists.iter().map(|a| (a, Selection { artists: vec![a.key.clone()], ..Default::default() })));
    for (choice, s) in sets.chain(albums.iter().map(|a| (a, Selection { albums: vec![a.key.clone()], ..Default::default() }))) {
        assert_eq!(s.size(&c).unwrap(), (choice.songs, choice.bytes), "{choice:?}");
    }
}
