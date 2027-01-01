//! Integration tests over the sample files in `sample-tracks/` (skipped when absent).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use vinile_library::{AppPaths, Library, LibraryEvent, Options};

fn samples() -> Option<PathBuf> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sample-tracks");
    p.is_dir().then(|| p.canonicalize().unwrap())
}

fn hash_dir(dir: &Path) -> HashMap<String, u64> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| {
            let bytes = std::fs::read(e.path()).unwrap();
            (e.file_name().to_string_lossy().into_owned(), xxhash_rust::xxh3::xxh3_64(&bytes))
        })
        .collect()
}

fn one<T: rusqlite::types::FromSql>(c: &Connection, sql: &str, p: impl rusqlite::Params) -> T {
    c.query_row(sql, p, |r| r.get(0)).unwrap()
}

/// Copy a few sample files into a fresh library folder.
fn small_library(names: &[&str]) -> Option<(tempfile::TempDir, PathBuf)> {
    let src = samples()?;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    for n in names {
        std::fs::copy(src.join(n), root.join(n)).unwrap();
    }
    Some((tmp, root))
}

#[test]
fn scan_models_the_sample_library_and_never_modifies_files() {
    let Some(src) = samples() else { return };
    let before = hash_dir(&src);
    let tmp = tempfile::tempdir().unwrap();
    let (lib, _rx) = Library::open(&src, AppPaths::under(tmp.path()), Options::default()).unwrap();
    let t = Instant::now();
    let r = lib.reconcile(false).unwrap();
    println!("first scan: {} added in {:?}", r.added.len(), t.elapsed());
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert_eq!(r.added.len(), 26);

    let c = lib.reader().unwrap();
    let credits = |title: &str| -> Vec<(String, bool)> {
        let mut q = c
            .prepare(
                "SELECT a.name, ta.featured FROM track_artists ta JOIN artists a ON a.id = ta.artist_id
                 JOIN tracks t ON t.id = ta.track_id WHERE t.title = ?1 ORDER BY ta.position",
            )
            .unwrap();
        q.query_map([title], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(credits("Antagonistic").len(), 3);
    assert_eq!(credits("Turret Opera (A Cappella)").len(), 2);
    assert_eq!(credits("Devil Do"), vec![("Holly Golightly & The Brokeoffs".to_string(), false)]);
    assert_eq!(credits("School Rooftop (Bird Sounds)").len(), 2);

    // Compilations
    let comp: Vec<(String, String)> = {
        let mut q = c.prepare("SELECT title, artist_display FROM albums WHERE compilation = 1 ORDER BY title").unwrap();
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(comp.len(), 2, "{comp:?}");
    assert!(comp.iter().all(|(_, a)| a == "Various Artists"));

    // Lyrics: LRC inside ©lyr is "synced", plain text is "plain".
    assert_eq!(one::<i64>(&c, "SELECT lyrics FROM tracks WHERE title = 'Tejano Blue'", []), 2);
    assert_eq!(one::<i64>(&c, "SELECT lyrics FROM tracks WHERE title = 'Optimistic'", []), 1);
    assert_eq!(one::<i64>(&c, "SELECT lyrics FROM tracks WHERE title = 'Videotape'", []), 0);

    // Technical + dates
    assert_eq!(one::<i64>(&c, "SELECT bit_depth FROM tracks WHERE title = 'Videotape'", []), 24);
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM tracks WHERE codec = 'AAC' AND lossless = 0", []), 12);
    assert_eq!(one::<i64>(&c, "SELECT original_year FROM tracks WHERE title = 'I Got Stung'", []), 1969);
    assert_eq!(one::<Option<i64>>(&c, "SELECT track_no FROM tracks WHERE title = 'おはようまだやろう'", []), None);
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM tracks WHERE audio_id IS NULL", []), 0);

    // Artwork rendered once per distinct cover, with files on disk.
    let arts: Vec<String> = {
        let mut q = c.prepare("SELECT hash FROM artwork").unwrap();
        q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    assert!(arts.len() >= 20);
    assert!(arts.iter().all(|h| lib.art().is_complete(h)));
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM tracks WHERE art_hash IS NULL", []), 0);

    // A second pass finds nothing to do.
    let r2 = lib.reconcile(false).unwrap();
    assert!(r2.is_empty());
    assert_eq!(r2.unchanged, 26);

    // Read-only guarantee.
    assert_eq!(before, hash_dir(&src), "sample files were modified!");
}

#[test]
fn rename_keeps_identity_and_repairs_playlists() {
    let names = ["Can_-_Thief.mp3", "Radiohead_-_Videotape.flac", "Radiohead_-_Optimistic.m4a"];
    let Some((tmp, root)) = small_library(&names) else { return };
    let playlist = "#EXTM3U\n#PLAYLIST:Mix\n#EXTART:Can\n#EXTALB:Delay 1968\n#EXTINF:303,Can - Thief\nCan_-_Thief.mp3\n#EXTINF:279,Radiohead - Videotape\nRadiohead_-_Videotape.flac\n# keep me\nMissing_-_Song.mp3\n";
    std::fs::write(root.join("Mix.m3u8"), playlist).unwrap();

    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let id: i64 = one(&c, "SELECT id FROM tracks WHERE path = 'Radiohead_-_Videotape.flac'", []);
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM playlist_entries WHERE track_id IS NOT NULL", []), 2);
    assert_eq!(one::<String>(&c, "SELECT title FROM playlists", []), "Mix");

    // A tagger/file manager renames the file.
    let old = root.join("Radiohead_-_Videotape.flac");
    let new = root.join("Radiohead - Videotape (In Rainbows).flac");
    std::fs::rename(&old, &new).unwrap();
    let r = lib.apply_paths(&[old, new]).unwrap();
    assert_eq!(r.renamed.len(), 1);
    assert!(r.added.is_empty() && r.missing.is_empty());
    assert_eq!(r.playlists_repaired, vec!["Mix".to_string()]);

    let c = lib.reader().unwrap();
    assert_eq!(one::<i64>(&c, "SELECT id FROM tracks WHERE path = 'Radiohead - Videotape (In Rainbows).flac'", []), id);
    let written = std::fs::read_to_string(root.join("Mix.m3u8")).unwrap();
    assert_eq!(written, playlist.replace("Radiohead_-_Videotape.flac", "Radiohead - Videotape (In Rainbows).flac"));
    assert_eq!(one::<i64>(&c, "SELECT track_id FROM playlist_entries WHERE position = 1", []), id);
    // The unresolvable entry is preserved, just not linked.
    assert_eq!(one::<Option<i64>>(&c, "SELECT track_id FROM playlist_entries WHERE position = 2", []), None);
}

#[test]
fn delete_then_restore_keeps_id() {
    let names = ["Can_-_Thief.mp3", "Bratty_-_tdbn.mp3"];
    let Some((tmp, root)) = small_library(&names) else { return };
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let id: i64 = one(&c, "SELECT id FROM tracks WHERE path = 'Can_-_Thief.mp3'", []);
    let f = root.join("Can_-_Thief.mp3");
    let keep = tmp.path().join("thief.bak");
    std::fs::rename(&f, &keep).unwrap();
    let r = lib.apply_paths(std::slice::from_ref(&f)).unwrap();
    assert_eq!(r.missing, vec![id]);
    assert!(one::<Option<i64>>(&c, "SELECT missing_since FROM tracks WHERE id = ?1", [id]).is_some());
    std::fs::copy(&keep, &f).unwrap();
    let r = lib.apply_paths(&[f]).unwrap();
    assert_eq!(r.restored, vec![id]);
    assert_eq!(one::<Option<i64>>(&c, "SELECT missing_since FROM tracks WHERE id = ?1", [id]), None);
}

#[test]
fn watcher_picks_up_new_renamed_and_deleted_files() {
    let Some((tmp, root)) = small_library(&["Can_-_Thief.mp3"]) else { return };
    let src = samples().unwrap();
    let (lib, rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    while rx.try_recv().is_ok() {}
    let _w = lib.watch().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let wait = |what: &str, pred: &dyn Fn(&vinile_library::Report) -> bool| {
        let t = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(LibraryEvent::Changed(r)) if pred(&r) => {
                    println!("{what}: picked up in {:?}", t.elapsed());
                    return t.elapsed();
                }
                Ok(_) => {}
                Err(_) => panic!("{what}: no event within 10 s"),
            }
        }
    };

    // New file copied in (like a download or sync).
    std::fs::copy(src.join("Bratty_-_tdbn.mp3"), root.join("Bratty_-_tdbn.mp3")).unwrap();
    let d1 = wait("new file", &|r| r.added.len() == 1);
    // Renamed.
    std::fs::rename(root.join("Bratty_-_tdbn.mp3"), root.join("Bratty - tdbn.mp3")).unwrap();
    let d2 = wait("rename", &|r| r.renamed.len() == 1);
    // Deleted.
    std::fs::remove_file(root.join("Bratty - tdbn.mp3")).unwrap();
    let d3 = wait("delete", &|r| r.missing.len() == 1);
    for d in [d1, d2, d3] {
        assert!(d < Duration::from_secs(3), "too slow: {d:?}");
    }
}

#[test]
fn watcher_picks_up_whole_folders() {
    // A folder that is moved, or deleted at once, is one event about the folder: none about
    // what is in it.
    let Some((tmp, root)) = small_library(&["Can_-_Thief.mp3"]) else { return };
    let src = samples().unwrap();
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(outside.join("Album/CD 1")).unwrap();
    std::fs::copy(src.join("Bratty_-_tdbn.mp3"), outside.join("Album/CD 1/tdbn.mp3")).unwrap();
    std::fs::copy(src.join("Radiohead_-_Life_in_a_Glasshouse.mp3"), outside.join("Album/life.mp3")).unwrap();
    std::fs::write(outside.join("Album/list.m3u8"), "life.mp3\n").unwrap();
    std::fs::write(outside.join("Album/cover.jpg"), "x").unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let _w = lib.watch().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let c = lib.reader().unwrap();
    let here = || one::<String>(&c, "SELECT COALESCE(group_concat(path, '|'), '') FROM (SELECT path FROM tracks WHERE missing_since IS NULL ORDER BY path)", []);
    let lists = || one::<i64>(&c, "SELECT COUNT(*) FROM playlists", []);
    let mut wrong = Vec::new();
    let mut wait = |what: &str, want: &str, playlists: i64| {
        let t = Instant::now();
        while (here().as_str(), lists()) != (want, playlists) && t.elapsed() < Duration::from_secs(8) {
            std::thread::sleep(Duration::from_millis(20));
        }
        if (here().as_str(), lists()) != (want, playlists) {
            wrong.push(format!("{what}: {} ({} playlists)", here(), lists()));
            lib.reconcile(false).unwrap();
        }
    };
    let (thief, album) = ("Can_-_Thief.mp3", root.join("Album"));
    std::fs::rename(outside.join("Album"), &album).unwrap();
    wait("moved in", "Album/CD 1/tdbn.mp3|Album/life.mp3|Can_-_Thief.mp3", 1);
    let id = |p: &str| one::<i64>(&c, "SELECT id FROM tracks WHERE path = ?1", [p]);
    let before = id("Album/life.mp3");
    std::fs::rename(&album, root.join("Best")).unwrap();
    wait("renamed", "Best/CD 1/tdbn.mp3|Best/life.mp3|Can_-_Thief.mp3", 1);
    assert_eq!(id("Best/life.mp3"), before, "the same track, with its history");
    std::fs::rename(root.join("Best"), outside.join("Album")).unwrap();
    wait("moved out, as to the trash", thief, 0);
    std::fs::rename(outside.join("Album"), &album).unwrap();
    wait("put back", "Album/CD 1/tdbn.mp3|Album/life.mp3|Can_-_Thief.mp3", 1);
    assert_eq!(id("Album/CD 1/tdbn.mp3"), one::<i64>(&c, "SELECT MAX(id) FROM tracks WHERE path LIKE '%tdbn%'", []));
    // What is done inside a folder that was moved in is seen too.
    std::fs::rename(album.join("CD 1/tdbn.mp3"), album.join("CD 1/b.mp3")).unwrap();
    wait("a file in it", "Album/CD 1/b.mp3|Album/life.mp3|Can_-_Thief.mp3", 1);
    std::fs::remove_dir_all(album.join("CD 1")).unwrap();
    wait("a folder in it deleted", "Album/life.mp3|Can_-_Thief.mp3", 1);
    // A name that only begins the same is another folder's.
    std::fs::create_dir(root.join("Album 2")).unwrap();
    std::fs::copy(src.join("Bratty_-_tdbn.mp3"), root.join("Album 2/c.mp3")).unwrap();
    wait("another", "Album 2/c.mp3|Album/life.mp3|Can_-_Thief.mp3", 1);
    std::fs::remove_dir_all(&album).unwrap();
    wait("deleted", "Album 2/c.mp3|Can_-_Thief.mp3", 0);
    std::fs::rename(root.join("Album 2"), root.join(".hidden")).unwrap();
    wait("hidden", thief, 0);
    // And back to single files in a folder made just now.
    std::fs::create_dir(&album).unwrap();
    std::fs::copy(src.join("Bratty_-_tdbn.mp3"), album.join("a.mp3")).unwrap();
    wait("a new folder", "Album/a.mp3|Can_-_Thief.mp3", 0);
    // The music folder itself goes (its drive, say): that isn't taken for a clean-up.
    // (Once nothing more is said about the copy just made.)
    std::thread::sleep(Duration::from_millis(1_500));
    std::fs::rename(&root, tmp.path().join("away")).unwrap();
    std::thread::sleep(Duration::from_millis(1_500));
    wait("the drive gone", "Album/a.mp3|Can_-_Thief.mp3", 0);
    std::fs::rename(tmp.path().join("away"), &root).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn shared_covers_are_linked_for_every_track() {
    // Several files with the same embedded cover in one scan batch (regression: tracks written
    // before the one that rendered the shared cover lost their artwork link).
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    for i in 0..8 {
        std::fs::copy(src.join("Radiohead_-_Life_in_a_Glasshouse.mp3"), root.join(format!("copy{i}.mp3"))).unwrap();
        std::fs::copy(src.join("Radiohead_-_Pulk-Pull_Revolving_Doors.m4a"), root.join(format!("pulk{i}.m4a"))).unwrap();
    }
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM tracks WHERE art_hash IS NULL", []), 0);
}

#[test]
fn playlist_entries_match_across_unicode_normalisation() {
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    // File name in decomposed form (e + U+0301), playlist entry in composed form (é).
    let nfd_name = "Zoe\u{0301}_-_Luna_(Live).mp3";
    std::fs::copy(src.join("Can_-_Thief.mp3"), root.join(nfd_name)).unwrap();
    std::fs::write(root.join("Accents.m3u8"), "#EXTM3U\n#EXTINF:303,Zoé - Luna\nZoé_-_Luna_(Live).mp3\n").unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM playlist_entries WHERE track_id IS NOT NULL", []), 1);
    // The file on disk keeps its own form; the DB path is the real name.
    assert_eq!(one::<String>(&c, "SELECT path FROM tracks", []), nfd_name);
    // The playlist entry now uses the exact on-disk bytes (other players compare byte for byte);
    // everything else in the file is unchanged.
    let written = std::fs::read_to_string(root.join("Accents.m3u8")).unwrap();
    assert_eq!(written, format!("#EXTM3U\n#EXTINF:303,Zoé - Luna\n{nfd_name}\n"));
    // A second pass finds nothing more to do (our own write is recognised).
    let r = lib.reconcile(false).unwrap();
    assert!(r.playlists_repaired.is_empty() && r.playlists_changed.is_empty());
}

#[test]
fn normalisation_repair_respects_the_setting() {
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::copy(src.join("Can_-_Thief.mp3"), root.join("Zoe\u{0301}.mp3")).unwrap();
    let original = "#EXTM3U\nZoé.mp3\n";
    std::fs::write(root.join("A.m3u8"), original).unwrap();
    let opts = Options { auto_repair_playlists: false, ..Options::default() };
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), opts).unwrap();
    lib.reconcile(false).unwrap();
    assert_eq!(std::fs::read_to_string(root.join("A.m3u8")).unwrap(), original);
    let c = lib.reader().unwrap();
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM playlist_entries WHERE track_id IS NOT NULL", []), 1);
}

#[test]
fn mp4_with_latin1_bytes_in_a_utf8_atom_keeps_later_tags() {
    // Some taggers write Latin-1 into atoms flagged UTF-8; lofty then drops every later atom.
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    let mut bytes = std::fs::read(src.join("Radiohead_-_Pulk-Pull_Revolving_Doors.m4a")).unwrap();
    let pos = bytes.windows(9).position(|w| w == b"Greenwood").expect("composer atom");
    bytes[pos + 6] = 0xf6; // "Greenw\xf6od": invalid UTF-8, Latin-1 'ö'
    std::fs::write(root.join("broken.m4a"), &bytes).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    assert_eq!(one::<String>(&c, "SELECT composer FROM tracks", []), "Jonny Greenwöod");
    assert_eq!(one::<i64>(&c, "SELECT lyrics FROM tracks", []), 1);
    assert_eq!(one::<String>(&c, "SELECT a.title FROM tracks t JOIN albums a ON a.id = t.album_id", []), "Amnesiac");
    assert!(one::<Option<String>>(&c, "SELECT art_hash FROM tracks", []).is_some());
}

#[test]
fn play_events_are_recorded_and_counted() {
    use vinile_library::plays::{End, PlayEvent};
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::copy(src.join("Can_-_Thief.mp3"), root.join("a.mp3")).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let id: i64 = one(&c, "SELECT id FROM tracks", []);
    let ev = |ms, end, at| PlayEvent { track_id: id, started_at_ms: at, ms_played: ms, duration_ms: Some(303_000), context: Some("album:1".into()), end };
    assert!(lib.record_play(&ev(200_000, End::Finished, 1_000)).unwrap().counted);
    assert!(lib.record_play(&ev(5_000, End::Next, 2_000)).unwrap().skipped);
    assert!(lib.record_play(&ev(303_000, End::Finished, 3_000)).unwrap().counted);
    let s = lib.track_stats(&c, id).unwrap();
    assert_eq!((s.plays, s.skips, s.first_played_ms, s.last_played_ms), (2, 1, Some(1_000), Some(3_000)));
    // History survives a rescan and the file disappearing.
    std::fs::remove_file(root.join("a.mp3")).unwrap();
    lib.reconcile(false).unwrap();
    assert_eq!(lib.track_stats(&c, id).unwrap().plays, 2);
}

#[test]
fn playlist_editing_writes_the_m3u8() {
    use vinile_library::edit::EntryRef;
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    for f in ["Can_-_Thief.mp3", "Radiohead_-_Optimistic.m4a", "Chavela_Vargas_-_La_Llorona.flac"] {
        std::fs::copy(src.join(f), root.join(f)).unwrap();
    }
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let id_of = |p: &str| one::<i64>(&c, "SELECT id FROM tracks WHERE path = ?1", [p]);
    let (a, b, d) = (id_of("Can_-_Thief.mp3"), id_of("Radiohead_-_Optimistic.m4a"), id_of("Chavela_Vargas_-_La_Llorona.flac"));

    let pl = lib.create_playlist("Late / night", &[a, b]).unwrap();
    let file = root.join("Late - night.m3u8");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("#EXTM3U\n#PLAYLIST:Late / night\n#EXTART:Can\n"), "{text}");
    assert!(text.contains("#EXTINF:303,Can - Thief\nCan_-_Thief.mp3\n"), "{text}");
    assert!(lib.create_playlist("Late / night", &[]).is_err());

    lib.add_to_playlist(pl, &[d], Some(1)).unwrap();
    let locs = |c: &rusqlite::Connection| -> Vec<String> {
        let mut q = c.prepare("SELECT location FROM playlist_entries WHERE playlist_id = ?1 ORDER BY position").unwrap();
        q.query_map([pl], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(locs(&c), ["Can_-_Thief.mp3", "Chavela_Vargas_-_La_Llorona.flac", "Radiohead_-_Optimistic.m4a"]);

    // Someone else appends a line meanwhile: our next edit keeps it.
    let mut t = std::fs::read_to_string(&file).unwrap();
    t.push_str("# a comment from elsewhere\nmissing.mp3\n");
    std::fs::write(&file, t).unwrap();
    // Move the last of our three (index 2) to the front, as the UI saw it.
    lib.move_in_playlist(pl, &[EntryRef { position: 2, location: "Radiohead_-_Optimistic.m4a".into() }], 0).unwrap();
    assert_eq!(
        locs(&c),
        ["Radiohead_-_Optimistic.m4a", "Can_-_Thief.mp3", "Chavela_Vargas_-_La_Llorona.flac", "missing.mp3"]
    );
    assert!(std::fs::read_to_string(&file).unwrap().contains("# a comment from elsewhere\nmissing.mp3\n"));
    // The missing entry is kept and shown unresolved.
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM playlist_entries WHERE track_id IS NULL", []), 1);

    // Remove with a stale position: found again by location.
    lib.remove_from_playlist(pl, &[EntryRef { position: 0, location: "Can_-_Thief.mp3".into() }]).unwrap();
    assert_eq!(locs(&c), ["Radiohead_-_Optimistic.m4a", "Chavela_Vargas_-_La_Llorona.flac", "missing.mp3"]);

    // Rename keeps the id; the old file is gone, #PLAYLIST updated.
    lib.set_playlist_cover("Late - night.m3u8", Some("cover-1.jpg")).unwrap();
    lib.rename_playlist(pl, "Mornings").unwrap();
    assert!(!file.exists());
    let new = std::fs::read_to_string(root.join("Mornings.m3u8")).unwrap();
    assert!(new.starts_with("#EXTM3U\n#PLAYLIST:Mornings\n"));
    assert_eq!(one::<String>(&c, "SELECT path FROM playlists WHERE id = ?1", [pl]), "Mornings.m3u8");
    assert_eq!(Library::playlist_cover(&c, "Mornings.m3u8").unwrap().as_deref(), Some("cover-1.jpg"));
    // A rescan agrees with the mirror (no duplicate rows, nothing re-read).
    let r = lib.reconcile(false).unwrap();
    assert!(r.playlists_changed.is_empty());
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM playlists", []), 1);
}

#[test]
fn likes_and_ignore_patterns() {
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(root.join("Podcasts")).unwrap();
    std::fs::copy(src.join("Can_-_Thief.mp3"), root.join("Can_-_Thief.mp3")).unwrap();
    std::fs::copy(src.join("Bratty_-_tdbn.mp3"), root.join("Podcasts/ep1.mp3")).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let ep: i64 = one(&c, "SELECT id FROM tracks WHERE path = 'Podcasts/ep1.mp3'", []);
    lib.set_like(ep, true).unwrap();
    assert!(Library::likes(&c).unwrap().contains(&ep));
    // Ignoring the folder hides the track but keeps its id and like.
    lib.set_options(Options { ignore: vec!["Podcasts/*".into()], ..Options::default() });
    lib.reconcile(false).unwrap();
    assert_eq!(one::<i64>(&c, "SELECT count(*) FROM tracks WHERE missing_since IS NULL", []), 1);
    lib.set_options(Options::default());
    lib.reconcile(false).unwrap();
    assert_eq!(one::<i64>(&c, "SELECT id FROM tracks WHERE path = 'Podcasts/ep1.mp3' AND missing_since IS NULL", []), ep);
    assert!(Library::likes(&c).unwrap().contains(&ep));
    lib.set_like(ep, false).unwrap();
    assert!(Library::likes(&c).unwrap().is_empty());
    assert!(vinile_library::wildcard_match("*.WAV", "x/y.wav"));
    assert!(!vinile_library::wildcard_match("a?c", "abbc"));
}

#[test]
fn online_data_is_cached_and_queued() {
    use vinile_library::online::{CachedLyrics, QueuedScrobble};
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::copy(src.join("Can_-_Thief.mp3"), root.join("Can_-_Thief.mp3")).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let t: i64 = one(&c, "SELECT id FROM tracks", []);

    // Lyrics cache and offsets.
    assert!(Library::cached_lyrics(&c, t).unwrap().is_none());
    lib.store_lyrics(t, &CachedLyrics { synced: Some("[00:01.00]hi".into()), found: true, ..Default::default() }).unwrap();
    let l = Library::cached_lyrics(&c, t).unwrap().unwrap();
    assert!(l.found && l.synced.as_deref() == Some("[00:01.00]hi") && l.plain.is_none());
    lib.set_lyrics_offset(t, -500).unwrap();
    assert_eq!(Library::lyrics_offset(&c, t).unwrap(), -500);
    lib.set_lyrics_offset(t, 0).unwrap();
    assert_eq!(Library::lyrics_offset(&c, t).unwrap(), 0);

    // Artist pictures: to fetch → not found → not retried until the delay passes.
    let todo = Library::artists_to_fetch(&c, 30 * 86_400_000).unwrap();
    assert_eq!(todo.len(), 1);
    let artist = todo[0].artist_id;
    lib.save_artist_image(artist, None).unwrap();
    assert!(Library::artists_to_fetch(&c, 30 * 86_400_000).unwrap().is_empty());
    assert_eq!(Library::artists_to_fetch(&c, -1).unwrap().len(), 1);
    lib.forget_artist_image(artist).unwrap();
    assert_eq!(Library::artists_to_fetch(&c, 30 * 86_400_000).unwrap().len(), 1);

    // A saved picture survives rescans (the orphan cleanup must not touch it), and goes away
    // with its artist.
    let img = {
        let mut buf = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(64, 64, image::Rgb([200, 40, 40])).write_to(&mut buf, image::ImageFormat::Png).unwrap();
        buf.into_inner()
    };
    let hash = vinile_library::artwork::hash_bytes(&img);
    let info = lib.art().render(&hash, &img).unwrap();
    lib.save_artist_image(artist, Some((&info, "deezer", "https://example.invalid/a.jpg"))).unwrap();
    lib.reconcile(true).unwrap();
    let rows = Library::artist_images(&c).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].hash.as_deref(), Some(hash.as_str()));
    assert!(rows[0].tint.is_some(), "the picture's palette is kept");
    std::fs::remove_file(root.join("Can_-_Thief.mp3")).unwrap();
    lib.reconcile(false).unwrap();

    // Scrobble queue.
    let s = QueuedScrobble { artist: "Can".into(), title: "Thief".into(), timestamp: 1_700_000_000, ..Default::default() };
    lib.queue_scrobble(&s, &["lastfm", "listenbrainz"]).unwrap();
    lib.queue_scrobble(&QueuedScrobble { timestamp: 1_600_000_000, ..s.clone() }, &["lastfm"]).unwrap();
    let q = Library::queued_scrobbles(&c, "lastfm", 50).unwrap();
    assert_eq!(q.len(), 2);
    assert_eq!(q[0].timestamp, 1_600_000_000, "oldest first");
    assert_eq!(Library::queued_scrobble_count(&c, "listenbrainz").unwrap(), 1, "each service has its own queue");
    assert_eq!(Library::queued_scrobble_count(&c, "librefm").unwrap(), 0);
    lib.bump_scrobble_attempts(&[q[0].id]).unwrap();
    assert_eq!(Library::queued_scrobbles(&c, "lastfm", 50).unwrap()[0].attempts, 1);
    lib.remove_scrobbles(&[q[0].id, q[1].id]).unwrap();
    assert_eq!(Library::queued_scrobble_count(&c, "lastfm").unwrap(), 0);
    assert_eq!(Library::queued_scrobble_count(&c, "listenbrainz").unwrap(), 1, "sending to one service leaves the others");
    let lb = Library::queued_scrobbles(&c, "listenbrainz", 50).unwrap();
    lib.remove_scrobbles(&[lb[0].id]).unwrap();

    // Import: duplicates skipped, own plays tell where imports must stop, undo works.
    assert_eq!(lib.import_plays(&[(t, 1_000, Some(200_000)), (t, 2_000, None)]).unwrap(), 2);
    assert_eq!(lib.import_plays(&[(t, 1_000, Some(200_000))]).unwrap(), 0);
    assert_eq!(Library::imported_play_count(&c).unwrap(), 2);
    assert_eq!(Library::first_own_play_ms(&c).unwrap(), None);
    assert_eq!(Library::play_stats(&c).unwrap()[&t].plays, 2);
    assert_eq!(lib.remove_imported_plays().unwrap(), 2);
}

#[test]
fn analysis_is_stored_per_audio_and_follows_copies() {
    use vinile_library::analysis::AnalysisData;
    let names = ["Can_-_Thief.mp3", "Bratty_-_tdbn.mp3", "Aclara_-_Arial.m4a"];
    let Some((tmp, root)) = small_library(&names) else { return };
    // A second copy of the same audio under another name.
    std::fs::copy(root.join("Can_-_Thief.mp3"), root.join("Thief (copy).mp3")).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();

    let pending = lib.pending_analysis(1).unwrap();
    assert_eq!(pending.len(), 3, "one job per distinct audio");
    assert!(pending.iter().all(|p| p.path.is_absolute() && p.path.exists()));
    let counts = Library::analysis_counts(&c, 1).unwrap();
    assert_eq!((counts.total, counts.done, counts.failed), (3, 0, 0));

    let data = AnalysisData { embedding: vec![0.5; 1280], styles: vec![0.1; 400], moods: vec![0.2; 8], bliss: Some(vec![0.3; 20]) };
    for p in &pending[..2] {
        lib.save_analysis(&p.audio_id, 1, 123.0, Ok(&data)).unwrap();
    }
    lib.save_analysis(&pending[2].audio_id, 1, 0.0, Err("too short")).unwrap();
    assert!(lib.pending_analysis(1).unwrap().is_empty());
    let counts = Library::analysis_counts(&c, 1).unwrap();
    assert_eq!((counts.total, counts.done, counts.failed), (3, 2, 1));
    assert_eq!(Library::analysis_failures(&c, 1).unwrap().len(), 1);

    // Both copies of the shared audio get the result; the failed one is left out.
    let loaded = Library::load_analysis(&c).unwrap();
    let thief_ids: Vec<i64> = {
        let mut q = c.prepare("SELECT id FROM tracks WHERE path LIKE '%Thief%'").unwrap();
        q.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    assert_eq!(thief_ids.len(), 2);
    let ok_audio: Vec<&str> = pending[..2].iter().map(|p| p.audio_id.as_str()).collect();
    let thief_audio: String = one(&c, "SELECT audio_id FROM tracks WHERE path = 'Can_-_Thief.mp3'", []);
    if ok_audio.contains(&thief_audio.as_str()) {
        assert!(thief_ids.iter().all(|id| loaded.iter().any(|(t, _)| t == id)));
    }
    assert!(loaded.iter().all(|(_, d)| *d == data));
    assert_eq!(loaded.len(), 3, "two copies + one other track");

    // A new pipeline version asks for everything again; results stay usable meanwhile.
    assert_eq!(lib.pending_analysis(2).unwrap().len(), 3);
    assert_eq!(Library::load_analysis(&c).unwrap().len(), 3);

    // "Not this mood".
    let id = thief_ids[0];
    lib.set_mood_exclusion(id, "happy", true).unwrap();
    lib.set_mood_exclusion(id, "happy", true).unwrap();
    assert_eq!(Library::mood_exclusions(&c).unwrap(), vec![(id, "happy".to_string())]);
    lib.set_mood_exclusion(id, "happy", false).unwrap();
    assert!(Library::mood_exclusions(&c).unwrap().is_empty());

    // MAEST: only analysed audio waits for it, once per audio; results follow copies too.
    let waiting = lib.pending_maest(1).unwrap();
    assert_eq!(waiting.len(), 2, "the failed track gets no MAEST");
    assert!(waiting.iter().all(|w| ok_audio.contains(&w.audio_id.as_str())));
    assert_eq!(Library::maest_counts(&c, 1).unwrap(), vinile_library::analysis::AnalysisCounts { total: 2, done: 0, failed: 0 });
    let emb = vec![0.25f32; 1536];
    lib.save_maest(&waiting[0].audio_id, 1, 120.0, Ok(&emb)).unwrap();
    lib.save_maest(&waiting[1].audio_id, 1, 0.0, Err("broken")).unwrap();
    assert!(lib.pending_maest(1).unwrap().is_empty());
    let counts = Library::maest_counts(&c, 1).unwrap();
    assert_eq!((counts.total, counts.done, counts.failed), (2, 1, 1));
    let maest = Library::load_maest(&c).unwrap();
    let copies: i64 = one(&c, "SELECT COUNT(*) FROM tracks WHERE audio_id = ?1", [&waiting[0].audio_id]);
    assert_eq!(maest.len() as i64, copies);
    assert!(maest.values().all(|v| *v == emb));
    assert_eq!(lib.pending_maest(2).unwrap().len(), 2, "a new MAEST version asks again");

    lib.clear_analysis().unwrap();
    assert_eq!(lib.pending_analysis(1).unwrap().len(), 3);
    assert!(Library::load_maest(&c).unwrap().is_empty(), "Analyse again forgets MAEST too");
}

#[test]
fn insights_over_the_sample_library() {
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let (lib, _rx) = Library::open(&src, AppPaths::under(tmp.path()), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let i = vinile_library::insights::compute(&c).unwrap();
    assert_eq!(i.basic.tracks, 26);
    assert_eq!(i.quality.lossless.tracks, 3);
    assert_eq!(i.quality.lossless.tracks + i.quality.lossy.tracks, 26);
    assert_eq!(i.quality.codecs.iter().map(|s| s.tracks).sum::<i64>(), 26);
    assert_eq!(i.basic.size, i.quality.lossless.bytes + i.quality.lossy.bytes);
    // Sample tracks sit loose in one folder: nothing is split, and nobody played anything yet.
    assert!(i.hygiene.split_albums.is_empty());
    assert!(i.hygiene.vanished.is_empty());
    assert_eq!(i.listening.plays(), 0);
    assert!(i.listening.0.iter().all(|l| l.skip_rate().is_none()));
    // Every track without a year shows up once.
    let no_year: i64 = one(&c, "SELECT COUNT(*) FROM tracks WHERE COALESCE(original_year, year) IS NULL", []);
    assert_eq!(vinile_library::insights::Hygiene::count(&i.hygiene.no_year) as i64, no_year);
    assert_eq!(i.shape.decades.iter().map(|d| d.owned).sum::<i64>(), 26 - no_year);
}

#[test]
fn backup_round_trip_moves_state_to_another_library() {
    use vinile_library::backup::{self, ExportOptions, Mode, RestoreOptions};
    use vinile_library::mixes::ResumePoint;
    use vinile_library::plays::{End, PlayEvent};
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let mut names: Vec<String> = std::fs::read_dir(&src).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();

    // Library A with some history.
    let root_a = tmp.path().join("A/Music");
    std::fs::create_dir_all(&root_a).unwrap();
    for n in &names {
        std::fs::copy(src.join(n), root_a.join(n)).unwrap();
    }
    let (a, _rx) = Library::open(&root_a, AppPaths::under(&tmp.path().join("A/app")), Options::default()).unwrap();
    a.reconcile(false).unwrap();
    let ca = a.reader().unwrap();
    let thief: i64 = one(&ca, "SELECT id FROM tracks WHERE path = 'Can_-_Thief.mp3'", []);
    let album: i64 = one(&ca, "SELECT album_id FROM tracks WHERE id = ?1", [thief]);
    let others: Vec<i64> = {
        let mut q = ca.prepare("SELECT id FROM tracks WHERE id != ?1 ORDER BY id LIMIT 2").unwrap();
        q.query_map([thief], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    let ev = |ms, end, at, ctx: String| PlayEvent { track_id: thief, started_at_ms: at, ms_played: ms, duration_ms: Some(303_000), context: Some(ctx), end };
    a.record_play(&ev(200_000, End::Finished, 1_000, format!("album:{album}"))).unwrap();
    a.record_play(&ev(5_000, End::Next, 2_000, format!("radio:track:{thief}"))).unwrap();
    for id in [thief, others[0], others[1]] {
        a.set_like(id, true).unwrap();
    }
    a.set_lyrics_offset(thief, 250).unwrap();
    a.set_mood_exclusion(thief, "happy", true).unwrap();
    a.save_resume_point(&ResumePoint {
        context: format!("album:{album}"),
        track_id: thief,
        position_ms: 12_000,
        finished: false,
        shuffled: false,
        heard: vec![thief],
        updated_at_ms: 5_000,
    })
    .unwrap();
    a.create_playlist("Road", &[thief, others[0]]).unwrap();
    let covers = tmp.path().join("A/app/data/playlist-covers");
    std::fs::create_dir_all(&covers).unwrap();
    std::fs::write(covers.join("road.jpg"), b"not really a jpeg").unwrap();
    a.set_playlist_cover("Road.m3u8", Some("road.jpg")).unwrap();
    let audio: String = one(&ca, "SELECT audio_id FROM tracks WHERE id = ?1", [thief]);
    a.save_analysis(&audio, 1, 30.0, Err("test row")).unwrap();

    let music_before = hash_dir(&root_a);
    let zip = tmp.path().join("backup.zip");
    let m = a.export_backup(&zip, &ExportOptions { analysis: true, playlists: true, settings: Some(br#"{"compact_rows":true}"#.to_vec()) }).unwrap();
    assert_eq!(hash_dir(&root_a), music_before, "a backup never touches the music folder");
    let c = &m.counts;
    assert_eq!((c.plays, c.likes, c.lyrics_offsets, c.mood_exclusions, c.resume, c.playlists, c.playlist_covers, c.analysis), (2, 3, 1, 1, 1, 1, 1, 1));
    // Both playbacks are kept; one counts as a play (the 5 s one was a skip).
    assert_eq!(c.counted_plays, 1);

    // Library B: other ids (Thief scanned last, renamed), no playlist yet.
    let root_b = tmp.path().join("B/Music");
    std::fs::create_dir_all(&root_b).unwrap();
    let (b_lib, _rx2) = Library::open(&root_b, AppPaths::under(&tmp.path().join("B/app")), Options::default()).unwrap();
    for n in names.iter().filter(|n| *n != "Can_-_Thief.mp3") {
        std::fs::copy(src.join(n), root_b.join(n)).unwrap();
    }
    b_lib.reconcile(false).unwrap();
    std::fs::copy(src.join("Can_-_Thief.mp3"), root_b.join("renamed.mp3")).unwrap();
    b_lib.reconcile(false).unwrap();
    let cb = b_lib.reader().unwrap();
    let thief_b: i64 = one(&cb, "SELECT id FROM tracks WHERE path = 'renamed.mp3'", []);
    let album_b: i64 = one(&cb, "SELECT album_id FROM tracks WHERE id = ?1", [thief_b]);
    assert_ne!(thief_b, thief, "the second library numbers its tracks differently");
    assert_ne!(album_b, album);

    let bk = backup::read_backup(&zip).unwrap();
    assert_eq!(bk.settings.as_deref(), Some(&br#"{"compact_rows":true}"#[..]));
    let p = bk.preview(&b_lib).unwrap();
    assert_eq!(p.matched, c.tracks);
    assert!(p.unmatched.is_empty());
    assert_eq!(p.missing_playlists, vec!["Road.m3u8".to_string()]);
    let music_b = hash_dir(&root_b);
    let r = b_lib.restore_backup(&bk, &p, RestoreOptions { mode: Mode::Merge, analysis: true, playlists: true }).unwrap();
    assert_eq!((r.plays, r.listens, r.likes, r.lyrics_offsets, r.mood_exclusions, r.resume, r.playlist_covers, r.analysis), (1, 2, 3, 1, 1, 1, 1, 1));
    assert_eq!(r.playlists_written, vec!["Road.m3u8".to_string()]);
    // Only the playlist was added to the music folder.
    let mut after = hash_dir(&root_b);
    assert!(after.remove("Road.m3u8").is_some());
    assert_eq!(after, music_b);
    assert_eq!(one::<i64>(&cb, "SELECT COUNT(*) FROM play_events WHERE track_id = ?1", [thief_b]), 2);
    assert_eq!(one::<String>(&cb, "SELECT context FROM play_events WHERE started_at = 1000", []), format!("album:{album_b}"));
    assert_eq!(one::<String>(&cb, "SELECT context FROM play_events WHERE started_at = 2000", []), format!("radio:track:{thief_b}"));
    assert_eq!(one::<i64>(&cb, "SELECT track_id FROM resume WHERE context = ?1", [format!("album:{album_b}")]), thief_b);
    assert_eq!(one::<i64>(&cb, "SELECT offset_ms FROM lyrics_offsets WHERE track_id = ?1", [thief_b]), 250);
    // The playlist comes back as it was: the entry for the file renamed here doesn't resolve
    // (Insights lists it under playlist entries without a file).
    assert_eq!(one::<i64>(&cb, "SELECT COUNT(*) FROM playlist_entries e JOIN playlists p ON p.id = e.playlist_id WHERE p.path = 'Road.m3u8' AND e.track_id IS NOT NULL", []), 1);
    assert!(tmp.path().join("B/app/data/playlist-covers/road.jpg").is_file());

    // Merging again adds nothing.
    let p = bk.preview(&b_lib).unwrap();
    assert!(p.missing_playlists.is_empty());
    let r = b_lib.restore_backup(&bk, &p, RestoreOptions { mode: Mode::Merge, analysis: true, playlists: true }).unwrap();
    assert_eq!((r.plays, r.likes, r.resume, r.playlists_written.len()), (0, 0, 0, 0));

    // Replacing makes the state the backup's.
    b_lib.record_play(&PlayEvent { track_id: thief_b, started_at_ms: 9_000, ms_played: 1_000, duration_ms: None, context: None, end: End::Stopped }).unwrap();
    b_lib.set_like(thief_b, false).unwrap();
    let r = b_lib.restore_backup(&bk, &p, RestoreOptions { mode: Mode::Replace, analysis: false, playlists: false }).unwrap();
    assert_eq!((r.plays, r.listens, r.likes), (1, 2, 3));
    assert_eq!(one::<i64>(&cb, "SELECT COUNT(*) FROM play_events", []), 2);
    assert_eq!(one::<i64>(&cb, "SELECT COUNT(*) FROM likes", []), 3);
}

/// A FLAC version of a sample MP3 (made with ffmpeg in the test's own folder), with
/// optional tag overrides. None when ffmpeg isn't installed.
fn flac_version(src: &Path, out: &Path, tags: &[(&str, &str)]) -> Option<()> {
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i"]).arg(src).args(["-map", "0:a", "-map_metadata", "0", "-c:a", "flac", "-sample_fmt", "s16"]);
    for (k, v) in tags {
        cmd.arg("-metadata").arg(format!("{k}={v}"));
    }
    let ok = cmd.arg(out).status().ok()?.success();
    ok.then_some(())
}

fn thief_play(id: i64, at: i64) -> vinile_library::plays::PlayEvent {
    use vinile_library::plays::{End, PlayEvent};
    PlayEvent { track_id: id, started_at_ms: at, ms_played: 300_000, duration_ms: Some(303_000), context: Some(format!("radio:track:{id}")), end: End::Finished }
}

#[test]
fn a_replaced_file_keeps_history_and_playlist_spots_and_can_be_undone() {
    use vinile_library::replace::How;
    let names = ["Can_-_Thief.mp3", "Molly_Nilsson_-_Gun_Control.mp3"];
    let Some((tmp, root)) = small_library(&names) else { return };
    let scratch = tmp.path().join("new");
    std::fs::create_dir_all(&scratch).unwrap();
    let flac = scratch.join("Can - Thief.flac");
    if flac_version(&root.join("Can_-_Thief.mp3"), &flac, &[]).is_none() {
        return;
    }
    let playlist = "#EXTM3U\n#PLAYLIST:Mix\n#EXTINF:303,Can - Thief\nCan_-_Thief.mp3\n# keep me\nMolly_Nilsson_-_Gun_Control.mp3\n";
    std::fs::write(root.join("Mix.m3u8"), playlist).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let id: i64 = one(&c, "SELECT id FROM tracks WHERE title = 'Thief'", []);
    lib.record_play(&thief_play(id, 1_000)).unwrap();
    lib.record_play(&thief_play(id, 2_000)).unwrap();
    lib.set_like(id, true).unwrap();

    // The MP3 goes; a FLAC of the same song arrives (separately, as two batches).
    let old = root.join("Can_-_Thief.mp3");
    std::fs::remove_file(&old).unwrap();
    let r = lib.apply_paths(std::slice::from_ref(&old)).unwrap();
    assert_eq!(r.missing, vec![id]);
    let new = root.join("Can - Thief.flac");
    std::fs::copy(&flac, &new).unwrap();
    let r = lib.apply_paths(std::slice::from_ref(&new)).unwrap();
    assert!(r.added.is_empty(), "{r:?}");
    assert_eq!(r.replaced.len(), 1);
    let rep = &r.replaced[0];
    assert_eq!((rep.track_id, rep.how, rep.old_format.as_str(), rep.new_format.as_str()), (id, How::Auto, "MP3 320", "FLAC 16/44.1"));
    assert_eq!(rep.playlists, vec!["Mix.m3u8".to_string()]);

    let c = lib.reader().unwrap();
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM tracks WHERE title = 'Thief'", []), 1);
    assert_eq!(one::<String>(&c, "SELECT path FROM tracks WHERE id = ?1", [id]), "Can - Thief.flac");
    assert_eq!(one::<String>(&c, "SELECT codec FROM tracks WHERE id = ?1", [id]), "FLAC");
    assert_eq!(one::<Option<i64>>(&c, "SELECT missing_since FROM tracks WHERE id = ?1", [id]), None);
    assert_eq!(lib.track_stats(&c, id).unwrap().plays, 2);
    assert!(Library::likes(&c).unwrap().contains(&id));
    // Only the entry changed in the playlist, and it now finds the track.
    assert_eq!(std::fs::read_to_string(root.join("Mix.m3u8")).unwrap(), playlist.replace("Can_-_Thief.mp3", "Can - Thief.flac"));
    assert_eq!(one::<i64>(&c, "SELECT track_id FROM playlist_entries WHERE position = 0", []), id);
    let recent = Library::recent_replacements(&c, 10).unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].old_path, "Can_-_Thief.mp3");
    drop(c);

    // Played once more from the FLAC, then undone: the FLAC is its own track again with the
    // play made since; the older history stays with the (missing) MP3.
    lib.record_play(&thief_play(id, rep.at + 10)).unwrap();
    let n = lib.undo_replacement(rep.id).unwrap();
    let c = lib.reader().unwrap();
    assert_ne!(n, id);
    assert!(one::<Option<i64>>(&c, "SELECT missing_since FROM tracks WHERE id = ?1", [id]).is_some());
    assert_eq!(one::<String>(&c, "SELECT path FROM tracks WHERE id = ?1", [id]), "Can_-_Thief.mp3");
    assert_eq!(one::<String>(&c, "SELECT codec FROM tracks WHERE id = ?1", [n]), "FLAC");
    assert_eq!((lib.track_stats(&c, id).unwrap().plays, lib.track_stats(&c, n).unwrap().plays), (2, 1));
    assert!(Library::likes(&c).unwrap().contains(&id));
    assert_eq!(std::fs::read_to_string(root.join("Mix.m3u8")).unwrap(), playlist);
    assert!(Library::recent_replacements(&c, 10).unwrap().is_empty());
    // Not offered again.
    assert!(Library::replacement_suggestions(&c).unwrap().is_empty());
    assert!(lib.undo_replacement(rep.id).is_err());
}

#[test]
fn copy_first_then_delete_also_replaces() {
    let Some((tmp, root)) = small_library(&["Can_-_Thief.mp3"]) else { return };
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let id: i64 = one(&c, "SELECT id FROM tracks", []);
    lib.record_play(&thief_play(id, 1_000)).unwrap();
    let new = root.join("Thief.flac");
    if flac_version(&root.join("Can_-_Thief.mp3"), &new, &[]).is_none() {
        return;
    }
    // Both there: two tracks, nothing replaced.
    let r = lib.apply_paths(std::slice::from_ref(&new)).unwrap();
    assert_eq!(r.added.len(), 1);
    assert!(r.replaced.is_empty());
    let flac_id = r.added[0];
    lib.record_play(&thief_play(flac_id, 2_000)).unwrap();
    // The MP3 goes: the FLAC's own play comes along.
    let old = root.join("Can_-_Thief.mp3");
    std::fs::remove_file(&old).unwrap();
    let r = lib.apply_paths(&[old]).unwrap();
    assert_eq!(r.replaced.len(), 1, "{r:?}");
    assert!(r.missing.is_empty());
    let c = lib.reader().unwrap();
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM tracks", []), 1);
    assert_eq!(one::<i64>(&c, "SELECT id FROM tracks", []), id);
    assert_eq!(lib.track_stats(&c, id).unwrap().plays, 2);
    // Nothing names the FLAC's own id any more (the next new track may get it): its play
    // came along, and the radio it started is now the track's radio.
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM play_events WHERE track_id = ?1", [flac_id]), 0);
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM play_events WHERE context = ?1", [format!("radio:track:{flac_id}")]), 0);
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM play_events WHERE context = ?1", [format!("radio:track:{id}")]), 2);
}

#[test]
fn weaker_matches_are_suggested_not_done() {
    use vinile_library::replace::How;
    let Some((tmp, root)) = small_library(&["Can_-_Thief.mp3", "Molly_Nilsson_-_Gun_Control.mp3"]) else { return };
    let scratch = tmp.path().join("new");
    std::fs::create_dir_all(&scratch).unwrap();
    let remaster = scratch.join("remaster.flac");
    let other = scratch.join("other.flac");
    let tags = [("title", "Thief (2009 Remaster)"), ("album", "Delay 1968 (Remastered)"), ("MusicBrainz Release Group Id", "")];
    if flac_version(&root.join("Can_-_Thief.mp3"), &remaster, &tags).is_none() {
        return;
    }
    flac_version(&root.join("Molly_Nilsson_-_Gun_Control.mp3"), &other, &[("title", "Thief"), ("artist", "Can")]).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let id: i64 = one(&c, "SELECT id FROM tracks WHERE title = 'Thief'", []);
    lib.record_play(&thief_play(id, 1_000)).unwrap();

    let old = root.join("Can_-_Thief.mp3");
    std::fs::remove_file(&old).unwrap();
    let a = root.join("Can - Thief (2009 Remaster).flac");
    let b = root.join("Can - Thief (live).flac");
    std::fs::copy(&remaster, &a).unwrap();
    std::fs::copy(&other, &b).unwrap();
    let r = lib.apply_paths(&[old, a, b]).unwrap();
    assert!(r.replaced.is_empty(), "{r:?}");
    assert_eq!(r.added.len(), 2);
    let c = lib.reader().unwrap();
    let remaster_id: i64 = one(&c, "SELECT id FROM tracks WHERE title = 'Thief (2009 Remaster)'", []);
    // The live one is 70 s shorter: not a candidate.
    let s = Library::replacement_suggestions(&c).unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].missing, s[0].candidates.clone()), (id, vec![remaster_id]));

    // "Not the same song" is remembered.
    lib.reject_replacement(id, remaster_id).unwrap();
    assert!(Library::replacement_suggestions(&c).unwrap().is_empty());
    // Picking it by hand still works.
    let rep = lib.take_over(id, remaster_id, How::Manual).unwrap();
    assert_eq!(rep.how, How::Manual);
    let c = lib.reader().unwrap();
    assert_eq!(one::<String>(&c, "SELECT title FROM tracks WHERE id = ?1", [id]), "Thief (2009 Remaster)");
    assert_eq!(lib.track_stats(&c, id).unwrap().plays, 1);
    assert!(lib.take_over(id, remaster_id, How::Manual).is_err());
}

#[test]
fn renamed_versions_are_suggested_not_done() {
    let organ = "The_Organ_-_No_One_Has_Ever_Looked_So_Dead.mp3";
    let Some((tmp, root)) = small_library(&[organ, "Can_-_Thief.mp3"]) else { return };
    let scratch = tmp.path().join("new");
    std::fs::create_dir_all(&scratch).unwrap();
    // The same audio from another source, its title worded differently; and a file by the
    // same artist, as long, with another title.
    let reworded = scratch.join("reworded.flac");
    let unrelated = scratch.join("unrelated.flac");
    if flac_version(&root.join(organ), &reworded, &[("title", "No One Ever Looked So Dead")]).is_none() {
        return;
    }
    flac_version(&root.join(organ), &unrelated, &[("title", "Brother")]).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let id: i64 = one(&c, "SELECT id FROM tracks WHERE title = 'No One Has Ever Looked So Dead'", []);
    lib.set_like(id, true).unwrap();

    let old = root.join(organ);
    std::fs::remove_file(&old).unwrap();
    let a = root.join("The Organ - No One Ever Looked So Dead.flac");
    let b = root.join("The Organ - Brother.flac");
    std::fs::copy(&reworded, &a).unwrap();
    std::fs::copy(&unrelated, &b).unwrap();
    let r = lib.apply_paths(&[old, a, b]).unwrap();
    assert!(r.replaced.is_empty(), "{r:?}");
    assert_eq!(r.suggested, [id]);
    let c = lib.reader().unwrap();
    let new_id: i64 = one(&c, "SELECT id FROM tracks WHERE title = 'No One Ever Looked So Dead'", []);
    let s = Library::replacement_suggestions(&c).unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].missing, s[0].candidates.clone()), (id, vec![new_id]));
}

#[test]
fn backups_from_before_a_replacement_still_match() {
    use vinile_library::backup::{read_backup, ExportOptions};
    let Some((tmp, root)) = small_library(&["Can_-_Thief.mp3"]) else { return };
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let id: i64 = one(&lib.reader().unwrap(), "SELECT id FROM tracks", []);
    lib.record_play(&thief_play(id, 1_000)).unwrap();
    let zip = tmp.path().join("before.zip");
    lib.export_backup(&zip, &ExportOptions { analysis: false, playlists: false, settings: None }).unwrap();

    let old = root.join("Can_-_Thief.mp3");
    let new = root.join("Thief.flac");
    if flac_version(&old, &new, &[("title", "Thief (Remastered)"), ("MusicBrainz Release Group Id", "")]).is_none() {
        return;
    }
    std::fs::remove_file(&old).unwrap();
    lib.apply_paths(&[old, new.clone()]).unwrap();
    let c = lib.reader().unwrap();
    let s = Library::replacement_suggestions(&c).unwrap();
    assert_eq!(s.len(), 1);
    lib.take_over(s[0].missing, s[0].candidates[0], vinile_library::replace::How::Confirmed).unwrap();
    // Neither the audio, the path nor the title match any more; the log does.
    let p = read_backup(&zip).unwrap().preview(&lib).unwrap();
    assert_eq!((p.matched, p.unmatched.len()), (1, 0));
}

#[test]
fn checked_duplicates_stay_hidden_until_another_copy_turns_up() {
    use vinile_library::replace::How;
    let Some((tmp, root)) = small_library(&["Can_-_Thief.mp3", "Molly_Nilsson_-_Gun_Control.mp3"]) else { return };
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let a: i64 = one(&c, "SELECT id FROM tracks WHERE path = 'Can_-_Thief.mp3'", []);
    let gun: i64 = one(&c, "SELECT id FROM tracks WHERE path = 'Molly_Nilsson_-_Gun_Control.mp3'", []);
    let add = |name: &str| -> i64 {
        std::fs::copy(root.join("Can_-_Thief.mp3"), root.join(name)).unwrap();
        lib.apply_paths(&[root.join(name)]).unwrap().added[0]
    };
    let dups = || {
        let c = lib.reader().unwrap();
        let h = vinile_library::insights::compute(&c).unwrap().hygiene;
        (h.duplicates, h.duplicates_dismissed)
    };
    let b = add("Thief copy.mp3");
    let g = if a < b { vec![a, b] } else { vec![b, a] };
    assert_eq!(dups(), (vec![g.clone()], 0));
    // Checked: hidden, and counted.
    let marked = lib.dismiss_duplicates(&g).unwrap();
    assert_eq!(marked.len(), 1);
    assert_eq!(dups(), (vec![], 1));
    // Marking again adds nothing (Undo of the second would not unmark the first).
    assert!(lib.dismiss_duplicates(&g).unwrap().is_empty());
    lib.undismiss_duplicates(&marked).unwrap();
    assert_eq!(dups(), (vec![g.clone()], 0));
    lib.dismiss_duplicates(&g).unwrap();
    // Show Again, and its Undo.
    let cleared = lib.clear_duplicate_dismissals().unwrap();
    assert_eq!(dups().1, 0);
    lib.restore_duplicate_dismissals(&cleared).unwrap();
    assert_eq!(dups(), (vec![], 1));
    // A third copy: the whole group is listed again.
    let x = add("Thief copy 2.mp3");
    let (d, hidden) = dups();
    assert_eq!(hidden, 0);
    assert_eq!(d.len(), 1);
    assert!(d[0].contains(&a) && d[0].contains(&b) && d[0].contains(&x));
    // A track that takes over another's file keeps what was checked with it: `gun` becomes
    // the copy `x` (picked by hand), so (b, x) checked means (b, gun) checked.
    lib.dismiss_duplicates(&[b, x]).unwrap();
    std::fs::remove_file(root.join("Molly_Nilsson_-_Gun_Control.mp3")).unwrap();
    lib.apply_paths(&[root.join("Molly_Nilsson_-_Gun_Control.mp3")]).unwrap();
    lib.take_over(gun, x, How::Manual).unwrap();
    let c = lib.reader().unwrap();
    let (lo, hi) = (b.min(gun), b.max(gun));
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM duplicate_dismissals WHERE a = ?1 AND b = ?2", [lo, hi]), 1);
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM duplicate_dismissals WHERE a = ?1 OR b = ?1", [x]), 0);
}

#[test]
fn a_first_scan_reports_its_progress_and_the_folder_count_matches_it() {
    let Some(src) = samples() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    // The samples twice (52 files: enough to report progress), and a hidden folder a scan skips.
    for (dir, n) in [("a", usize::MAX), ("b", usize::MAX), (".hidden", 1)] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        for e in std::fs::read_dir(&src).unwrap().flatten().take(n) {
            std::fs::copy(e.path(), root.join(dir).join(e.file_name())).unwrap();
        }
    }
    assert_eq!(vinile_library::count_audio_files(&root), 52);
    let (lib, rx) = Library::open(&root, AppPaths::under(tmp.path()), Options::default()).unwrap();
    let r = lib.reconcile(false).unwrap();
    assert_eq!(r.added.len(), 52);
    let progress: Vec<(usize, usize)> = rx
        .try_iter()
        .filter_map(|e| match e {
            LibraryEvent::ScanProgress { done, total } => Some((done, total)),
            _ => None,
        })
        .collect();
    assert_eq!(progress.first(), Some(&(0, 52)));
    assert_eq!(progress.last(), Some(&(52, 52)));
    assert!(progress.windows(2).all(|w| w[0].0 <= w[1].0), "{progress:?}");
    // Nothing to read the second time: nothing to report.
    lib.reconcile(false).unwrap();
    assert!(!rx.try_iter().any(|e| matches!(e, LibraryEvent::ScanProgress { .. })));
}

// ---------- without the sample files ----------

/// A second of mono 8 kHz audio of its own (`n` makes it unlike the others).
fn wav(path: &Path, n: u8) {
    let data: Vec<u8> = (0..16_000u32).map(|i| (i as u8).wrapping_mul(n)).collect();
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
    std::fs::write(path, f).unwrap();
}

#[test]
fn a_playlist_that_cannot_be_written_does_not_stop_a_scan() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    let locked = root.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    wav(&root.join("one.wav"), 3);
    // "é" in two pieces in the playlist, in one on disk: a scan would rewrite that entry.
    wav(&root.join("caf\u{e9}.wav"), 5);
    let in_locked = "#EXTM3U\n../one.wav\n../cafe\u{301}.wav\n";
    std::fs::write(locked.join("Locked.m3u8"), in_locked).unwrap();
    std::fs::write(root.join("Open.m3u8"), "#EXTM3U\none.wav\n").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(locked.join("probe"), b"").is_ok() {
        return; // running as root: nothing is read-only
    }

    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    let first = lib.reconcile(false);
    std::fs::rename(root.join("one.wav"), root.join("two.wav")).unwrap();
    let second = lib.reconcile(false);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(first.unwrap().added.len(), 2);
    let r = second.unwrap();
    assert_eq!(r.renamed.len(), 1);
    // The one that could be written follows; the other is as it was, in the library too.
    assert_eq!(r.playlists_repaired, ["Open.m3u8"]);
    assert_eq!(std::fs::read_to_string(root.join("Open.m3u8")).unwrap(), "#EXTM3U\ntwo.wav\n");
    assert_eq!(std::fs::read_to_string(locked.join("Locked.m3u8")).unwrap(), in_locked);
    let c = lib.reader().unwrap();
    let entry = |pos: i64| -> (String, Option<String>) {
        c.query_row(
            "SELECT e.location, t.path FROM playlist_entries e JOIN playlists p ON p.id = e.playlist_id
             LEFT JOIN tracks t ON t.id = e.track_id WHERE p.path = 'locked/Locked.m3u8' AND e.position = ?1",
            [pos],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(entry(0), ("../one.wav".into(), Some("two.wav".into())));
    assert_eq!(entry(1), ("../cafe\u{301}.wav".into(), Some("caf\u{e9}.wav".into())));
    assert_eq!(std::fs::read_dir(&locked).unwrap().count(), 1, "no temp file is left");
}

#[test]
fn an_edit_and_a_repair_at_once_both_last() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    wav(&root.join("moves-0.wav"), 3);
    wav(&root.join("added.wav"), 5);
    // Long enough that reading, changing and writing it takes a moment.
    let filler: String = (0..3000).map(|i| format!("gone-{i}.wav\n")).collect();
    std::fs::write(root.join("P.m3u8"), format!("#EXTM3U\nmoves-0.wav\n{filler}")).unwrap();
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    let c = lib.reader().unwrap();
    let pl: i64 = one(&c, "SELECT id FROM playlists", []);
    let added: i64 = one(&c, "SELECT id FROM tracks WHERE path = 'added.wav'", []);
    const ROUNDS: usize = 25;
    std::thread::scope(|s| {
        s.spawn(|| {
            for i in 0..ROUNDS {
                let (old, new) = (root.join(format!("moves-{i}.wav")), root.join(format!("moves-{}.wav", i + 1)));
                std::fs::rename(&old, &new).unwrap();
                lib.apply_paths(&[old, new]).unwrap();
            }
        });
        s.spawn(|| {
            for _ in 0..ROUNDS {
                lib.add_to_playlist(pl, &[added], None).unwrap();
            }
        });
    });
    let text = std::fs::read_to_string(root.join("P.m3u8")).unwrap();
    assert_eq!(text.lines().filter(|l| *l == "added.wav").count(), ROUNDS, "every edit is there");
    assert_eq!(text.lines().nth(1), Some(format!("moves-{ROUNDS}.wav").as_str()), "and the last repair");
}

#[test]
fn adding_to_a_playlist_finds_what_it_has_already() {
    use vinile_library::edit::{AlreadyIn, EntryRef};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    // `copy` has the audio of `thief` under another name; `remaster` and `live` have their own.
    for (name, n) in [("thief", 1), ("gun", 3), ("copy", 1), ("remaster", 5), ("live", 7)] {
        wav(&root.join(format!("{name}.wav")), n);
    }
    let paths = AppPaths::under(&tmp.path().join("app"));
    let (lib, _rx) = Library::open(&root, paths.clone(), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    // (Tags, as files with them would have: the same song, and one a good deal longer.)
    let w = Connection::open(paths.db()).unwrap();
    for (name, title, ms) in [("thief", "Thief", 303_000), ("gun", "Gun Control", 200_000), ("remaster", "  THIEF ", 304_500), ("live", "Thief", 306_000)] {
        let n = w
            .execute("UPDATE tracks SET artist_display = 'Can', title = ?2, duration_ms = ?3 WHERE path = ?1 || '.wav'", rusqlite::params![name, title, ms])
            .unwrap();
        assert_eq!(n, 1);
    }
    let c = lib.reader().unwrap();
    let id = |p: &str| one::<i64>(&c, "SELECT id FROM tracks WHERE path = ?1", [p]);
    let [thief, gun, copy, remaster, live] = ["thief.wav", "gun.wav", "copy.wav", "remaster.wav", "live.wav"].map(id);
    let pl = lib.create_playlist("P", &[thief]).unwrap();
    let found = |tracks: &[i64]| lib.already_in(pl, tracks).unwrap();
    let of = |track: i64| AlreadyIn { track, present: thief };

    assert_eq!(found(&[gun, live]), [], "another song, and a version of another length");
    assert_eq!(found(&[gun, thief, thief]), [of(thief)], "each track once");
    assert_eq!(found(&[remaster, gun, copy]), [of(remaster), of(copy)], "other copies: the same tags, the same audio");
    // Checked in Insights as not the same: no longer a copy.
    let marked = lib.dismiss_duplicates(&[thief, remaster]).unwrap();
    assert_eq!(found(&[remaster, copy]), [of(copy)]);
    lib.undismiss_duplicates(&marked).unwrap();
    assert_eq!(found(&[remaster]), [of(remaster)]);

    // Added all the same, then taken back: the new entry goes, not the one that was there.
    let file = || std::fs::read_to_string(root.join("P.m3u8")).unwrap();
    lib.add_to_playlist(pl, &[gun], None).unwrap();
    let before = file();
    let added = lib.add_to_playlist(pl, &[thief, gun], Some(2)).unwrap();
    assert_eq!(added, [(2, "thief.wav"), (3, "gun.wav")].map(|(position, l)| EntryRef { position, location: l.into() }));
    assert_ne!(file(), before);
    lib.remove_from_playlist(pl, &added).unwrap();
    assert_eq!(file(), before);
}

/// A library over made-up sound files, named after what they hold.
fn made_up(files: &[(&str, u8)]) -> (tempfile::TempDir, PathBuf, std::sync::Arc<Library>) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Music");
    std::fs::create_dir_all(&root).unwrap();
    for (name, n) in files {
        std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
        wav(&root.join(name), *n);
    }
    let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
    lib.reconcile(false).unwrap();
    (tmp, root, lib)
}

#[test]
fn a_scan_and_the_watcher_at_once_add_a_song_once() {
    // At start-up both run: a song copied in just then is new to each of them.
    for round in 0..15 {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Music");
        std::fs::create_dir_all(&root).unwrap();
        let songs: Vec<PathBuf> = (1..=12u8).map(|n| root.join(format!("{n}.wav"))).collect();
        for (n, p) in (1..).step_by(2).zip(&songs) {
            wav(p, n);
        }
        let (lib, _rx) = Library::open(&root, AppPaths::under(&tmp.path().join("app")), Options::default()).unwrap();
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|s| {
            for n in 0..4 {
                let (lib, start, songs) = (&lib, &start, &songs);
                s.spawn(move || {
                    start.wait();
                    let r = if n == 0 { lib.reconcile(false) } else { lib.apply_paths(songs) };
                    r.unwrap_or_else(|e| panic!("round {round}: {e:#}"));
                });
            }
        });
        let c = lib.reader().unwrap();
        assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM tracks WHERE missing_since IS NULL", []), 12);
    }
}

#[test]
fn every_change_leaves_its_time_and_so_does_taking_it_back() {
    use vinile_library::changes::{What, last};
    use vinile_library::mixes::ResumePoint;
    let (_tmp, _root, lib) = made_up(&[("a.wav", 1), ("b.wav", 3)]);
    let c = lib.reader().unwrap();
    let id = |p: &str| one::<i64>(&c, "SELECT id FROM tracks WHERE path = ?1", [p]);
    let (a, b) = (id("a.wav"), id("b.wav"));
    let at = |what, t, item: &str| last(&c, what, t, item).unwrap();
    let wait = || std::thread::sleep(Duration::from_millis(3));

    assert_eq!(at(What::Like, a, ""), None);
    lib.set_like(a, false).unwrap();
    assert_eq!(at(What::Like, a, ""), None, "nothing was taken away");
    lib.set_like(a, true).unwrap();
    let liked = at(What::Like, a, "").unwrap();
    assert_eq!(one::<i64>(&c, "SELECT liked_at FROM likes WHERE track_id = ?1", [a]), liked);
    wait();
    lib.set_like(a, true).unwrap();
    assert_eq!(at(What::Like, a, ""), Some(liked), "liked already: no change");
    lib.set_like(a, false).unwrap();
    let gone = at(What::Like, a, "").unwrap();
    assert!(gone > liked);
    wait();
    lib.restore_likes(&[(a, liked)]).unwrap();
    assert!(at(What::Like, a, "").unwrap() > gone, "Undo is the latest word, though the like keeps its old date");
    assert_eq!(one::<i64>(&c, "SELECT liked_at FROM likes WHERE track_id = ?1", [a]), liked);

    lib.set_mood_exclusion(a, "happy", true).unwrap();
    let no = at(What::Mood, a, "happy").unwrap();
    assert_eq!(at(What::Mood, a, "sad"), None, "each mood has its own");
    wait();
    lib.set_mood_exclusion(a, "happy", false).unwrap();
    assert!(at(What::Mood, a, "happy").unwrap() > no);

    lib.set_lyrics_offset(a, 0).unwrap();
    assert_eq!(at(What::LyricsOffset, a, ""), None);
    lib.set_lyrics_offset(a, 250).unwrap();
    let set = at(What::LyricsOffset, a, "").unwrap();
    wait();
    lib.set_lyrics_offset(a, 250).unwrap();
    assert_eq!(at(What::LyricsOffset, a, ""), Some(set));
    lib.set_lyrics_offset(a, 0).unwrap();
    assert!(at(What::LyricsOffset, a, "").unwrap() > set);

    let point = ResumePoint { context: "album:1".into(), track_id: b, position_ms: 5, finished: false, shuffled: false, heard: vec![b], updated_at_ms: 9 };
    lib.save_resume_point(&point).unwrap();
    lib.forget_resume_point("album:2").unwrap();
    assert_eq!(at(What::Resume, 0, "album:2"), None);
    lib.forget_resume_point("album:1").unwrap();
    assert!(at(What::Resume, 0, "album:1").is_some());
    assert_eq!(at(What::Like, b, ""), None, "the other track was left alone");
}

#[test]
fn a_replaced_file_brings_its_changes_along() {
    use vinile_library::changes::{What, last};
    use vinile_library::replace::How;
    let (_tmp, root, lib) = made_up(&[("old.wav", 1), ("new.wav", 3)]);
    let c = lib.reader().unwrap();
    let id = |p: &str| one::<i64>(&c, "SELECT id FROM tracks WHERE path = ?1", [p]);
    let (old, new) = (id("old.wav"), id("new.wav"));
    lib.set_like(old, true).unwrap();
    std::thread::sleep(Duration::from_millis(3));
    lib.set_like(new, true).unwrap();
    lib.set_like(new, false).unwrap();
    lib.set_mood_exclusion(new, "sad", true).unwrap();
    let (like, mood) = (last(&c, What::Like, new, "").unwrap(), last(&c, What::Mood, new, "sad").unwrap());
    assert!(like > last(&c, What::Like, old, "").unwrap());
    std::fs::remove_file(root.join("old.wav")).unwrap();
    lib.apply_paths(&[root.join("old.wav")]).unwrap();
    lib.take_over(old, new, How::Manual).unwrap();
    assert_eq!(last(&c, What::Like, old, "").unwrap(), like, "the later of the two");
    assert_eq!(last(&c, What::Mood, old, "sad").unwrap(), mood);
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM state_changes WHERE track_id = ?1", [new]), 0, "its id may go to another track");
}

#[test]
fn a_restore_is_the_latest_change() {
    use vinile_library::backup::{self, ExportOptions, Mode, RestoreOptions};
    use vinile_library::changes::{What, last};
    let (tmp, _root, lib) = made_up(&[("a.wav", 1), ("b.wav", 3)]);
    let c = lib.reader().unwrap();
    let id = |p: &str| one::<i64>(&c, "SELECT id FROM tracks WHERE path = ?1", [p]);
    let (a, b) = (id("a.wav"), id("b.wav"));
    lib.set_like(a, true).unwrap();
    lib.set_mood_exclusion(a, "happy", true).unwrap();
    lib.set_lyrics_offset(a, 250).unwrap();
    let zip = tmp.path().join("backup.zip");
    lib.export_backup(&zip, &ExportOptions { analysis: false, playlists: false, settings: None }).unwrap();
    lib.set_like(a, false).unwrap();
    lib.set_like(b, true).unwrap();
    let before = [last(&c, What::Like, a, "").unwrap(), last(&c, What::Like, b, "").unwrap()].into_iter().max().unwrap().unwrap();
    std::thread::sleep(Duration::from_millis(3));
    let bk = backup::read_backup(&zip).unwrap();
    let p = bk.preview(&lib).unwrap();
    lib.restore_backup(&bk, &p, RestoreOptions { mode: Mode::Replace, analysis: false, playlists: false }).unwrap();
    for (what, t, item) in [(What::Like, a, ""), (What::Like, b, ""), (What::Mood, a, "happy"), (What::LyricsOffset, a, "")] {
        assert!(last(&c, what, t, item).unwrap() > Some(before), "{what:?} of {t}");
    }
    assert_eq!(one::<i64>(&c, "SELECT track_id FROM likes", []), a);
    // Merging what is there already changes nothing.
    let then = last(&c, What::Like, a, "").unwrap();
    std::thread::sleep(Duration::from_millis(3));
    lib.restore_backup(&bk, &p, RestoreOptions { mode: Mode::Merge, analysis: false, playlists: false }).unwrap();
    assert_eq!(last(&c, What::Like, a, "").unwrap(), then);
}

#[test]
fn a_playlist_keeps_its_own_id() {
    let (_tmp, root, lib) = made_up(&[("a.wav", 1)]);
    let c = lib.reader().unwrap();
    let uid = |path: &str| one::<String>(&c, "SELECT uid FROM playlists WHERE path = ?1", [path]);
    let first = lib.create_playlist("One", &[]).unwrap();
    lib.create_playlist("Two", &[]).unwrap();
    let (one_uid, two_uid) = (uid("One.m3u8"), uid("Two.m3u8"));
    assert_eq!(one_uid.len(), 32);
    assert_ne!(one_uid, two_uid);
    lib.rename_playlist(first, "Renamed").unwrap();
    assert_eq!(uid("Renamed.m3u8"), one_uid, "through a rename");
    std::fs::write(root.join("Renamed.m3u8"), "#EXTM3U\n#PLAYLIST:Renamed\na.wav\n").unwrap();
    lib.apply_paths(&[root.join("Renamed.m3u8")]).unwrap();
    assert_eq!(uid("Renamed.m3u8"), one_uid, "and an edit by another program");
    // Its row id goes to the next playlist; its own id doesn't.
    std::fs::remove_file(root.join("Two.m3u8")).unwrap();
    lib.apply_paths(&[root.join("Two.m3u8")]).unwrap();
    lib.create_playlist("Three", &[]).unwrap();
    assert_ne!(uid("Three.m3u8"), two_uid);
}

#[test]
fn a_rename_shows_what_another_program_had_just_added() {
    let (_tmp, root, lib) = made_up(&[("a.wav", 1), ("b.wav", 3)]);
    let c = lib.reader().unwrap();
    let a = one::<i64>(&c, "SELECT id FROM tracks WHERE path = 'a.wav'", []);
    let id = lib.create_playlist("Road", &[a]).unwrap();
    // Nobody saw this yet when the rename comes.
    let file = root.join("Road.m3u8");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}b.wav\n")).unwrap();
    lib.rename_playlist(id, "Trip").unwrap();
    let entries = || one::<i64>(&c, "SELECT COUNT(*) FROM playlist_entries WHERE playlist_id = ?1 AND track_id IS NOT NULL", [id]);
    assert_eq!(entries(), 2);
    assert_eq!(one::<String>(&c, "SELECT title || ' ' || path FROM playlists WHERE id = ?1", [id]), "Trip Trip.m3u8");
    lib.reconcile(false).unwrap();
    assert_eq!(entries(), 2);
}

#[test]
fn a_playlist_file_renamed_by_another_program_is_the_same_playlist() {
    let (_tmp, root, lib) = made_up(&[("a.wav", 1), ("b.wav", 3), ("c.wav", 5)]);
    let c = lib.reader().unwrap();
    let track = |p: &str| one::<i64>(&c, "SELECT id FROM tracks WHERE path = ?1", [p]);
    let road = lib.create_playlist("Road", &[track("a.wav"), track("b.wav")]).unwrap();
    let uid = one::<String>(&c, "SELECT uid FROM playlists WHERE id = ?1", [road]);
    let now = || one::<String>(&c, "SELECT group_concat(id || ' ' || uid || ' ' || path, ', ') FROM playlists", []);
    std::fs::rename(root.join("Road.m3u8"), root.join("Trip.m3u8")).unwrap();
    lib.reconcile(false).unwrap();
    assert_eq!(now(), format!("{road} {uid} Trip.m3u8"));
    // Edited as well, all while Vinile wasn't looking.
    let text = std::fs::read_to_string(root.join("Trip.m3u8")).unwrap();
    std::fs::remove_file(root.join("Trip.m3u8")).unwrap();
    std::fs::write(root.join("Third.m3u8"), format!("{text}c.wav\n")).unwrap();
    lib.reconcile(false).unwrap();
    assert_eq!(now(), format!("{road} {uid} Third.m3u8"));
    assert_eq!(one::<i64>(&c, "SELECT COUNT(*) FROM playlist_entries", []), 3);
    // Another one that comes as this one goes is another one.
    std::fs::remove_file(root.join("Third.m3u8")).unwrap();
    std::fs::write(root.join("Other.m3u8"), "#EXTM3U\n#PLAYLIST:Other\na.wav\n").unwrap();
    lib.reconcile(false).unwrap();
    assert_ne!(one::<String>(&c, "SELECT uid FROM playlists", []), uid);
}

#[test]
fn two_files_with_the_same_sound_each_match_their_own() {
    use vinile_library::matching::{Matcher, tracks_out};
    let (_tmp, _root, lib) = made_up(&[("a.wav", 1), ("copy/a.wav", 1), ("b.wav", 3)]);
    let c = lib.reader().unwrap();
    let out = tracks_out(&c, None).unwrap();
    assert_eq!(out.len(), 3);
    let found = Matcher::new(&c).unwrap().map(&out);
    for t in &out {
        assert_eq!(found.get(&t.id), Some(&t.id), "{}", t.path);
    }
}
