//! Print a summary of Insights for a library database (opened read-only).
//! `cargo run --release -p vinile-library --example insights -- path/to/library.db`

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).expect("library.db path");
    let c = vinile_library::db::open_reader(std::path::Path::new(&path))?;
    let t = std::time::Instant::now();
    let i = vinile_library::insights::compute(&c)?;
    println!("computed in {} ms", t.elapsed().as_millis());
    println!("{:?}", i.basic);
    let h = &i.hygiene;
    use vinile_library::insights::Hygiene;
    println!(
        "no art {} · no year {} · no track no {} · no genre {} · no album {} · no mbid {} · low-res {} · dup groups {} · mixed years {} · split {} · vanished {} · broken {}",
        Hygiene::count(&h.no_artwork), Hygiene::count(&h.no_year), Hygiene::count(&h.no_track_no), Hygiene::count(&h.no_genre),
        h.no_album.len(), Hygiene::count(&h.no_mbid), h.low_res_covers.len(), h.duplicates.len(), h.mixed_years.len(),
        h.split_albums.len(), h.vanished.len(), h.broken_entries.len()
    );
    for s in h.split_albums.iter().take(5) { println!("  split: {} in {} → {:?}", s.title, s.folder, s.albums); }
    for d in h.duplicates.iter().take(5) { println!("  dup: {d:?}"); }
    let q = &i.quality;
    println!("{:?} {:?}", q.lossless, q.lossy);
    println!("codecs {:?}", q.codecs);
    println!("rates {:?}", q.sample_rates);
    println!("bits {:?}", q.bit_depths);
    println!("kbps {:?}", q.bitrates);
    let kinds = |k| q.mixed_albums.iter().filter(|m| m.kind == k).count();
    use vinile_library::insights::Mix;
    println!("mixed albums {}: lossless+lossy {}, bitrates {}, formats {}", q.mixed_albums.len(), kinds(Mix::LosslessAndLossy), kinds(Mix::Bitrates), kinds(Mix::Formats));
    for m in q.mixed_albums.iter().take(8) {
        let title: String = c.query_row("SELECT title FROM albums WHERE id = ?1", [m.album], |r| r.get(0))?;
        println!("  {:?} {title}: {}", m.kind, m.sources.iter().map(|s| format!("{} ×{}", s.label, s.tracks.len())).collect::<Vec<_>>().join(" · "));
    }
    let s = &i.shape;
    println!("decades {:?}", s.decades);
    println!("artist sizes {:?}, big {}", s.artist_sizes, s.big_artists.len());
    println!("longest album {:?}", s.longest_album);
    for l in &i.listening.0 {
        println!("{:?}: {} plays ({} imported), {} min, {} songs, {} artists ({:?} new), genre {:?}, best day {:?}, streak {}, skip rate {:?}", l.range, l.plays, l.imported, l.ms / 60_000, l.songs, l.artists, l.new_artists, l.genre, l.best_day, l.streak, l.skip_rate());
        println!("  hours {:?}\n  weekdays {:?}", l.by_hour, l.by_weekday);
        println!("  artists {:?}", l.top_artists.iter().map(|a| (&a.name, a.plays)).collect::<Vec<_>>());
        println!("  songs {:?}", l.top_songs.iter().map(|s| (&s.title, s.plays, s.present)).collect::<Vec<_>>());
    }
    Ok(())
}
