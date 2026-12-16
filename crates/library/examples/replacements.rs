//! What "Replaced files" would show for a library database: missing files with possible new
//! versions. Migrates the database it is given, so point it at a copy.
//! `cargo run --release -p vinile-library --example replacements -- copy-of-library.db`

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).expect("library.db path (a copy)");
    let c = vinile_library::db::open_writer(std::path::Path::new(&path))?;
    let missing: i64 = c.query_row("SELECT COUNT(*) FROM tracks WHERE missing_since IS NOT NULL", [], |r| r.get(0))?;
    let s = vinile_library::Library::replacement_suggestions(&c)?;
    println!("{missing} missing tracks; {} with possible new versions", s.len());
    for x in &s {
        let g = &x.gone;
        println!("  {} — {} [{}] {} plays{}", g.artist, g.title, g.format, g.plays, if g.liked { ", liked" } else { "" });
        for &id in &x.candidates {
            let (t, a, codec, path): (String, String, String, String) =
                c.query_row("SELECT title, artist_display, codec, path FROM tracks WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            println!("      → {a} — {t} [{codec}] {path}");
        }
    }
    Ok(())
}
