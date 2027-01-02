//! Search that ignores case, accents and script: names are folded to ASCII (deunicode), so
//! "bjork" finds Björk and "toska" finds Тоска. Each query word must appear (substring); when
//! nothing does, a fuzzy pass (nucleo) catches typos.

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::Store;

pub fn fold(s: &str) -> String {
    let d = deunicode::deunicode(s);
    let mut out = String::with_capacity(d.len());
    let mut space = false;
    for c in d.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_whitespace() {
            if !space && !out.is_empty() {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out.trim_end().to_string()
}

/// Every word of the (folded) query appears in the (folded) text.
pub fn matches_all(folded_text: &str, folded_query: &str) -> bool {
    folded_query.split(' ').filter(|w| !w.is_empty()).all(|w| folded_text.contains(w))
}

#[derive(Default)]
pub struct SearchIndex {
    /// "title artist album" per track.
    pub tracks: Vec<String>,
    pub titles: Vec<String>,
    pub albums: Vec<String>,
    pub artists: Vec<String>,
    pub genres: Vec<String>,
    pub playlists: Vec<String>,
}

impl SearchIndex {
    pub fn build<A>(s: &Store<A>) -> SearchIndex {
        SearchIndex {
            tracks: s.tracks.iter().map(|t| fold(&format!("{} {} {}", t.title, t.artist, t.album_title))).collect(),
            titles: s.tracks.iter().map(|t| fold(&t.title)).collect(),
            albums: s.albums.iter().map(|a| fold(&format!("{} {}", a.title, a.artist))).collect(),
            artists: s.artists.iter().map(|a| fold(&a.name)).collect(),
            genres: s.genres.iter().map(|g| fold(&g.name)).collect(),
            playlists: s.playlists.iter().map(|p| fold(&p.title)).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Top {
    Track(usize),
    Album(usize),
    Artist(usize),
    Genre(usize),
    Playlist(usize),
}

#[derive(Default)]
pub struct Hits {
    pub top: Option<Top>,
    pub tracks: Vec<usize>,
    pub albums: Vec<usize>,
    pub artists: Vec<usize>,
    pub genres: Vec<usize>,
    pub playlists: Vec<usize>,
}

impl Hits {
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
            && self.albums.is_empty()
            && self.artists.is_empty()
            && self.genres.is_empty()
            && self.playlists.is_empty()
    }
}

struct Ranker {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Ranker {
    /// Indices of `hay` that match, best first, with a 0..1000 relevance.
    fn rank(&mut self, hay: &[String], query: &str, kind: AtomKind) -> Vec<(usize, u32)> {
        let pattern = Pattern::new(query, CaseMatching::Ignore, Normalization::Smart, kind);
        let mut out: Vec<(usize, u32)> = Vec::new();
        for (i, h) in hay.iter().enumerate() {
            if kind == AtomKind::Substring && !matches_all(h, query) {
                continue;
            }
            if let Some(score) = pattern.score(Utf32Str::new(h, &mut self.buf), &mut self.matcher) {
                // Prefer exact and prefix matches, and shorter names.
                let mut bonus = 0;
                if h == query {
                    bonus += 2000;
                } else if h.starts_with(query) {
                    bonus += 600;
                } else if h.split(' ').any(|w| w.starts_with(query)) {
                    bonus += 200;
                }
                let len_penalty = (h.len() as u32).min(200);
                out.push((i, score + bonus - len_penalty.min(score + bonus)));
            }
        }
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out
    }

    fn best(&mut self, hay: &[String], query: &str, min_fuzzy: u32) -> Vec<(usize, u32)> {
        let exact = self.rank(hay, query, AtomKind::Substring);
        if !exact.is_empty() {
            return exact;
        }
        let mut fuzzy = self.rank(hay, query, AtomKind::Fuzzy);
        // Fuzzy matches of short queries are mostly noise: keep only strong ones.
        fuzzy.retain(|(_, s)| *s >= min_fuzzy);
        fuzzy.truncate(30);
        fuzzy
    }
}

pub fn search<A>(store: &Store<A>, query: &str) -> Hits {
    let q = fold(query);
    if q.is_empty() {
        return Hits::default();
    }
    let min_fuzzy = 18 * q.len() as u32;
    let mut r = Ranker { matcher: Matcher::new(Config::DEFAULT), buf: Vec::new() };
    let ix = &store.search;
    let artists = r.best(&ix.artists, &q, min_fuzzy);
    let albums = r.best(&ix.albums, &q, min_fuzzy);
    let genres = r.best(&ix.genres, &q, min_fuzzy);
    let playlists = r.best(&ix.playlists, &q, min_fuzzy);
    let mut tracks = r.best(&ix.tracks, &q, min_fuzzy);
    // Within tracks, a title match outranks an artist/album match.
    for (i, s) in tracks.iter_mut() {
        if matches_all(&ix.titles[*i], &q) {
            *s += 300;
        }
    }
    tracks.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

    // Top result: an exact name wins; else the strongest of the leaders.
    let mut cands: Vec<(Top, u32)> = Vec::new();
    if let Some(&(i, s)) = artists.first() {
        cands.push((Top::Artist(i), s + 150));
    }
    if let Some(&(i, s)) = albums.first() {
        cands.push((Top::Album(i), s + 50));
    }
    if let Some(&(i, s)) = playlists.first() {
        cands.push((Top::Playlist(i), s + 100));
    }
    if let Some(&(i, s)) = genres.first() {
        cands.push((Top::Genre(i), s + 100));
    }
    if let Some(&(i, s)) = tracks.first() {
        cands.push((Top::Track(i), s));
    }
    let top = cands.into_iter().max_by_key(|c| c.1).map(|c| c.0);
    let ids = |v: Vec<(usize, u32)>| v.into_iter().map(|x| x.0).collect();
    Hits {
        top,
        tracks: ids(tracks),
        albums: ids(albums),
        artists: ids(artists),
        genres: ids(genres),
        playlists: ids(playlists),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding() {
        assert_eq!(fold("Björk"), "bjork");
        assert_eq!(fold("Молчат Дома  — Тоска"), "molchat doma -- toska");
        assert!(matches_all(&fold("Molchat Doma Тоска"), &fold("toska molchat")));
        assert!(!matches_all(&fold("Can Thief"), "thief radiohead"));
    }
}
