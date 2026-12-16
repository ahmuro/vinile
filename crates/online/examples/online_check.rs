//! Live check of the online sources:
//!   online_check lyrics "<artist>" "<title>" "<album>" <seconds>
//!   online_check artist "<name>" [mbid]
use vinile_online::{Http, images, lrclib};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let http = Http::new();
    match a.first().map(String::as_str) {
        Some("lyrics") => {
            let r = lrclib::find(&http, &a[1], &a[2], &a[3], a[4].parse()?)?;
            match r {
                Some(f) => println!(
                    "found id {} synced={} plain={} instrumental={}\n{}",
                    f.id,
                    f.synced_lyrics.is_some(),
                    f.plain_lyrics.is_some(),
                    f.instrumental,
                    f.synced_lyrics.or(f.plain_lyrics).unwrap_or_default().lines().take(4).collect::<Vec<_>>().join("\n")
                ),
                None => println!("not found"),
            }
        }
        Some("artist") => {
            let t = std::time::Instant::now();
            match images::artist_picture(&http, &a[1], a.get(2).map(String::as_str))? {
                Some(i) => println!("{} {} bytes from {} in {:?}", i.url, i.bytes.len(), i.source, t.elapsed()),
                None => println!("no picture ({:?})", t.elapsed()),
            }
        }
        _ => eprintln!("usage: online_check lyrics|artist …"),
    }
    Ok(())
}
