//! Turning tag strings into library entities: artist credits, album keys, normalised names.

use unicode_normalization::UnicodeNormalization;

/// Case/width/whitespace-insensitive identity for names ("The Moody Blues" ≡ "the  moody blues").
pub fn norm(s: &str) -> String {
    let lowered: String = s.nfkc().collect::<String>().to_lowercase();
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credit {
    pub name: String,
    pub featured: bool,
    pub mbid: Option<String>,
}

/// Separators that introduce featured artists inside an artist string.
const FEAT: [&str; 4] = [" feat. ", " feat ", " ft. ", " featuring "];

/// Split a value list that may hold one `;`-joined string or several values.
pub fn split_multi(values: &[String]) -> Vec<String> {
    values
        .iter()
        .flat_map(|v| v.split(';'))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Byte offset of `needle` (ASCII) in `hay`, ignoring ASCII case. The offset is into `hay`
/// itself: lowercasing first would shift it, since some letters change length ("İ" → "i̇").
fn find_ascii_ci(hay: &str, needle: &str) -> Option<usize> {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    (0..=h.len().checked_sub(n.len())?).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// Split one artist string: `;` separates co-artists; "feat."/"ft." introduce featured ones.
/// `&` and `,` are left alone ("Holly Golightly & The Brokeoffs" is one artist).
fn split_display(display: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for part in display.split(';') {
        let mut part = part.trim().to_string();
        // "Song Artist (feat. X)" style inside the artist field.
        let mut featured_tail: Vec<String> = Vec::new();
        if let Some(open) = find_ascii_ci(&part, "(feat")
            && let Some(close) = part[open..].find(')') {
                let inner = part[open + 1..open + close].to_string();
                let inner = inner.split_once(' ').map(|(_, r)| r.to_string()).unwrap_or_default();
                featured_tail.extend(inner.split([',', '&']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
                part = format!("{}{}", &part[..open], &part[open + close + 1..]).trim().to_string();
            }
        let cut = FEAT.iter().filter_map(|f| find_ascii_ci(&part, f).map(|i| (i, f.len()))).min();
        match cut {
            Some((i, len)) => {
                let main = part[..i].trim();
                if !main.is_empty() {
                    out.push((main.to_string(), false));
                }
                for f in part[i + len..].split([',', '&']) {
                    let f = f.trim();
                    if !f.is_empty() {
                        out.push((f.to_string(), true));
                    }
                }
            }
            None if !part.is_empty() => out.push((part, false)),
            None => {}
        }
        out.extend(featured_tail.into_iter().map(|f| (f, true)));
    }
    out
}

/// Build the artist credits for a track.
///
/// `display` is the ARTIST tag, `multi` the ARTISTS tag (may be absent or incomplete: in this
/// library some files list only the first of several artists there), `mbids` the MusicBrainz
/// artist ids (aligned by position when the counts match).
pub fn credits(display: &str, multi: &[String], mbids: &[String]) -> Vec<Credit> {
    let from_display = split_display(display);
    let from_multi: Vec<(String, bool)> = split_multi(multi).into_iter().map(|n| (n, false)).collect();
    // Prefer the richer list; on a tie ARTISTS wins (it carries canonical names).
    let chosen = if from_multi.len() >= from_display.len() && !from_multi.is_empty() { from_multi } else { from_display };
    let mut seen = std::collections::HashSet::new();
    let chosen: Vec<(String, bool)> = chosen.into_iter().filter(|(n, _)| seen.insert(norm(n))).collect();
    let ids = split_multi(mbids);
    let aligned = ids.len() == chosen.len();
    chosen
        .into_iter()
        .enumerate()
        .map(|(i, (name, featured))| Credit { name, featured, mbid: if aligned { Some(ids[i].clone()) } else { None } })
        .collect()
}

pub const VARIOUS_ARTISTS: &str = "Various Artists";

pub fn is_various(name: &str) -> bool {
    matches!(norm(name).as_str(), "various artists" | "various" | "va")
}

/// Albums are keyed by title + album artist (or as a compilation by title alone).
/// MusicBrainz release-group ids are kept as attributes, not keys, because they are present
/// on only some tracks of the same album in this library.
pub fn album_key(title: &str, album_artist: &str, compilation: bool) -> String {
    if compilation { format!("c|{}", norm(title)) } else { format!("a|{}|{}", norm(title), norm(album_artist)) }
}

/// First 4-digit year found in a date string ("2007", "2007-10-10", "2007/10").
pub fn parse_year(s: &str) -> Option<i32> {
    let digits: Vec<char> = s.chars().collect();
    digits.windows(4).find_map(|w| {
        if w.iter().all(|c| c.is_ascii_digit()) {
            let y: i32 = w.iter().collect::<String>().parse().ok()?;
            (1000..=2999).contains(&y).then_some(y)
        } else {
            None
        }
    })
}

/// "9/22" → (9, Some(22)); "16" → (16, None).
pub fn parse_index(s: &str) -> (Option<u32>, Option<u32>) {
    let mut it = s.split('/');
    let n = it.next().and_then(|v| v.trim().parse().ok());
    let total = it.next().and_then(|v| v.trim().parse().ok());
    (n, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(c: &[Credit]) -> Vec<(&str, bool)> {
        c.iter().map(|c| (c.name.as_str(), c.featured)).collect()
    }

    #[test]
    fn splitting_matches_library_conventions() {
        // ARTISTS lists only the first artist: the ARTIST split is richer and wins.
        let c = credits("Chris Cardena; Sebastian Robertson; Pacific Avenue", &["Chris Cardena".into()], &[]);
        assert_eq!(names(&c), vec![("Chris Cardena", false), ("Sebastian Robertson", false), ("Pacific Avenue", false)]);
        // ARTISTS as one ';'-joined value, aligned MBIDs.
        let c = credits(
            "Hisohkah; WMD",
            &["Hisohkah;WMD".into()],
            &["c99e7bb2-5585-49a6-b76f-078dc8809b0e;da3a05f6-6543-4419-99c4-7fa0988f0ac7".into()],
        );
        assert_eq!(names(&c), vec![("Hisohkah", false), ("WMD", false)]);
        assert_eq!(c[1].mbid.as_deref(), Some("da3a05f6-6543-4419-99c4-7fa0988f0ac7"));
        // '&' stays inside a band name.
        let c = credits("Holly Golightly & The Brokeoffs", &[], &[]);
        assert_eq!(names(&c), vec![("Holly Golightly & The Brokeoffs", false)]);
        // Featured artists.
        let c = credits("Gorillaz feat. Del the Funky Homosapien", &[], &[]);
        assert_eq!(names(&c), vec![("Gorillaz", false), ("Del the Funky Homosapien", true)]);
        let c = credits("A (feat. B & C)", &[], &[]);
        assert_eq!(names(&c), vec![("A", false), ("B", true), ("C", true)]);
        // Unicode names untouched; duplicates collapse.
        let c = credits("死んだ僕の彼女 [My Dead Girlfriend]; 死んだ僕の彼女 [my dead girlfriend]", &[], &[]);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn letters_that_change_length_when_lowercased() {
        // "İ" is 2 bytes, lowercased 3: offsets found in a lowercased copy used to cut these
        // in the wrong place, or past the end.
        let c = credits("İİİİİİİİİİ(feat. X)", &[], &[]);
        assert_eq!(names(&c), vec![("İİİİİİİİİİ", false), ("X", true)]);
        let c = credits("İlhan Erşahin FEAT. Kemal Çelik", &[], &[]);
        assert_eq!(names(&c), vec![("İlhan Erşahin", false), ("Kemal Çelik", true)]);
        let c = credits("ẞİİ (Feat. Ünal & Öz)", &[], &[]);
        assert_eq!(names(&c), vec![("ẞİİ", false), ("Ünal", true), ("Öz", true)]);
        // Shorter than any separator.
        assert_eq!(names(&credits("İ", &[], &[])), vec![("İ", false)]);
    }

    #[test]
    fn helpers() {
        assert_eq!(norm("  The   Moody Blues "), "the moody blues");
        assert_eq!(parse_year("2007-10-10"), Some(2007));
        assert_eq!(parse_year("1966"), Some(1966));
        assert_eq!(parse_year("n/a"), None);
        assert_eq!(parse_index("9/22"), (Some(9), Some(22)));
        assert_eq!(parse_index("16"), (Some(16), None));
        assert!(is_various("Various Artists"));
        assert_eq!(album_key("Kid A", "Radiohead", false), "a|kid a|radiohead");
        assert_eq!(album_key("Frida (OST)", "Various Artists", true), "c|frida (ost)");
    }
}
