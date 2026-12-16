//! Scan a music folder into a throwaway app directory and print a summary.
//! Usage: scan <music_dir> <app_dir> [--force]
use std::path::PathBuf;
use std::time::Instant;

use vinile_library::{AppPaths, Library, Options};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (root, app) = (PathBuf::from(&a[1]), PathBuf::from(&a[2]));
    let force = a.iter().any(|x| x == "--force");
    let (lib, _rx) = Library::open(&root, AppPaths::under(&app), Options::default())?;
    let t = Instant::now();
    let r = lib.reconcile(force)?;
    println!(
        "scan: +{} ~{} missing {} renamed {} unchanged {} errors {} in {:.1}s",
        r.added.len(), r.updated.len(), r.missing.len(), r.renamed.len(), r.unchanged, r.errors.len(),
        t.elapsed().as_secs_f64()
    );
    if !r.playlists_repaired.is_empty() {
        println!("playlists repaired: {:?}", r.playlists_repaired);
    }
    for (p, e) in r.errors.iter().take(10) {
        println!("  error: {p}: {e}");
    }
    let c = lib.reader()?;
    let q = |sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
    println!("tracks {} · albums {} (single-track {}) · artists {} · genres {} · covers {}",
        q("SELECT count(*) FROM tracks"), q("SELECT count(*) FROM albums"),
        q("SELECT count(*) FROM (SELECT album_id FROM tracks GROUP BY album_id HAVING count(*) = 1)"),
        q("SELECT count(*) FROM artists"), q("SELECT count(*) FROM genres"), q("SELECT count(*) FROM artwork"));
    println!("multi-artist tracks {} · featured credits {} · compilations {} · lyrics plain/synced {}/{}",
        q("SELECT count(*) FROM (SELECT track_id FROM track_artists GROUP BY track_id HAVING count(*) > 1)"),
        q("SELECT count(*) FROM track_artists WHERE featured = 1"),
        q("SELECT count(*) FROM albums WHERE compilation = 1"),
        q("SELECT count(*) FROM tracks WHERE lyrics = 1"), q("SELECT count(*) FROM tracks WHERE lyrics = 2"));
    println!("no cover {} · no year {} · no album {} · no genre {} · duplicate audio_id {}",
        q("SELECT count(*) FROM tracks WHERE art_hash IS NULL"), q("SELECT count(*) FROM tracks WHERE year IS NULL"),
        q("SELECT count(*) FROM tracks WHERE album_id IS NULL"), q("SELECT count(*) FROM tracks WHERE genre_id IS NULL"),
        q("SELECT count(*) FROM (SELECT audio_id FROM tracks GROUP BY audio_id HAVING count(*) > 1)"));
    let mut s = c.prepare("SELECT p.title, count(e.position), count(e.track_id) FROM playlists p LEFT JOIN playlist_entries e ON e.playlist_id = p.id GROUP BY p.id")?;
    for row in s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))? {
        let (t, n, ok) = row?;
        println!("playlist {t}: {n} entries, {ok} resolved");
    }
    Ok(())
}
