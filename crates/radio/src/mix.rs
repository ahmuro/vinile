//! Generated playlists (docs/design.md, Home and generated playlists): drawing tracks under diversity rules, grouping tracks into
//! sounds, and *flow ordering* (each track leads well into the next).
//!
//! Pure logic like the rest of the crate. The app decides which tracks are candidates and how
//! much each one is wanted; everything here is deterministic for a given [`Rng`], so a mix
//! made again for the same day comes out the same.

use std::collections::{HashMap, HashSet};

use crate::index::dot;
use crate::{Index, Rng, Weights};

/// A track a mix may pick.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: i64,
    /// How much it is wanted: its chance of being drawn, relative to the others (> 0).
    pub weight: f64,
    pub artists: Vec<i64>,
    pub album: Option<i64>,
    /// The song without version marks: one version of a song per mix.
    pub song: String,
}

/// At most this many tracks per artist and per album.
#[derive(Debug, Clone, Copy)]
pub struct Caps {
    pub per_artist: usize,
    pub per_album: usize,
}

/// Draws tracks into one list, keeping the caps across several draws (a mix made of familiar
/// tracks and new ones shares one artist count).
pub struct Picker {
    caps: Caps,
    per_artist: HashMap<i64, usize>,
    per_album: HashMap<i64, usize>,
    songs: HashSet<String>,
    taken: HashSet<i64>,
    pub ids: Vec<i64>,
}

impl Picker {
    pub fn new(caps: Caps) -> Picker {
        Picker { caps, per_artist: HashMap::new(), per_album: HashMap::new(), songs: HashSet::new(), taken: HashSet::new(), ids: Vec::new() }
    }

    /// Add up to `n` tracks of `cands`, drawn by weight without repeats. A weight is a chance
    /// rather than a rank, so lists change from one draw to the next while favouring what is
    /// wanted most. Added in draw order (roughly the most wanted first).
    pub fn draw(&mut self, cands: &[Candidate], n: usize, rng: &mut Rng) -> usize {
        // Efraimidis–Spirakis: the largest keys u^(1/w) are a weighted sample without
        // replacement (compared as ln(u)/w).
        let mut keyed: Vec<(f64, usize)> = cands
            .iter()
            .enumerate()
            .filter(|(_, c)| c.weight > 0.0 && c.weight.is_finite())
            .map(|(i, c)| (rng.next_f64().max(f64::MIN_POSITIVE).ln() / c.weight, i))
            .collect();
        keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut added = 0;
        for (_, i) in keyed {
            if added >= n {
                break;
            }
            if self.take(&cands[i]) {
                added += 1;
            }
        }
        added
    }

    /// Add one track if the rules allow it.
    pub fn take(&mut self, c: &Candidate) -> bool {
        if self.taken.contains(&c.id)
            || c.artists.iter().any(|a| self.per_artist.get(a).copied().unwrap_or(0) >= self.caps.per_artist)
            || c.album.is_some_and(|al| self.per_album.get(&al).copied().unwrap_or(0) >= self.caps.per_album)
            || (!c.song.is_empty() && self.songs.contains(&c.song))
        {
            return false;
        }
        for a in &c.artists {
            *self.per_artist.entry(*a).or_default() += 1;
        }
        if let Some(al) = c.album {
            *self.per_album.entry(al).or_default() += 1;
        }
        if !c.song.is_empty() {
            self.songs.insert(c.song.clone());
        }
        self.taken.insert(c.id);
        self.ids.push(c.id);
        true
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

/// Up to `n` tracks of `cands` drawn by weight within `caps` (see [`Picker::draw`]).
pub fn pick(cands: &[Candidate], n: usize, caps: Caps, rng: &mut Rng) -> Vec<i64> {
    let mut p = Picker::new(caps);
    p.draw(cands, n, rng);
    p.ids
}

/// Same artist twice in a row: a step no flow takes while it has another choice.
const SAME_ARTIST: f32 = 1.0;

/// How well `b` follows `a`: the score radio ranks its next track by (sounding alike, a smooth
/// change of tempo and loudness, a similar mood). Symmetric.
fn step(index: &Index, w: &Weights, a: i64, b: i64) -> f32 {
    index.sim(a, b).unwrap_or(0.0) + w.smooth * index.smoothness(a, b) + w.mood * index.mood_continuity(a, b)
}

/// Order `ids` so that each track leads well into the next: a path through all of them that
/// keeps every step alike in sound, tempo, loudness and mood, with no artist twice in a row
/// where that can be helped. Greedy from the first track (which stays first), then improved
/// by 2-opt (reversing stretches while that makes the steps better).
pub fn flow(index: &Index, ids: &[i64], w: &Weights, same_artist: impl Fn(i64, i64) -> bool) -> Vec<i64> {
    let n = ids.len();
    if n < 3 {
        return ids.to_vec();
    }
    let mut s = vec![0f32; n * n];
    for i in 0..n {
        for j in i + 1..n {
            let mut v = step(index, w, ids[i], ids[j]);
            if same_artist(ids[i], ids[j]) {
                v -= SAME_ARTIST;
            }
            s[i * n + j] = v;
            s[j * n + i] = v;
        }
    }
    let mut path = Vec::with_capacity(n);
    let mut used = vec![false; n];
    path.push(0);
    used[0] = true;
    for _ in 1..n {
        let cur = path[path.len() - 1];
        let next = (0..n).filter(|&j| !used[j]).max_by(|&a, &b| s[cur * n + a].total_cmp(&s[cur * n + b])).expect("a track is left");
        used[next] = true;
        path.push(next);
    }
    // 2-opt on an open path with a fixed start: reversing path[i..=j] replaces the steps
    // (i−1 → i) and (j → j+1) with (i−1 → j) and (i → j+1); the steps inside are symmetric.
    for _ in 0..30 {
        let mut better = false;
        for i in 1..n - 1 {
            for j in i + 1..n {
                let (a, b, c) = (path[i - 1], path[i], path[j]);
                let d = path.get(j + 1).copied();
                let before = s[a * n + b] + d.map_or(0.0, |d| s[c * n + d]);
                let after = s[a * n + c] + d.map_or(0.0, |d| s[b * n + d]);
                if after > before + 1e-6 {
                    path[i..=j].reverse();
                    better = true;
                }
            }
        }
        if !better {
            break;
        }
    }
    path.into_iter().map(|k| ids[k]).collect()
}

/// The sum of the steps along `ids` in this order (to compare orderings).
pub fn flow_score(index: &Index, ids: &[i64], w: &Weights, same_artist: impl Fn(i64, i64) -> bool) -> f32 {
    ids.windows(2).map(|p| step(index, w, p[0], p[1]) - if same_artist(p[0], p[1]) { SAME_ARTIST } else { 0.0 }).sum()
}

/// Group tracks into at most `k` sounds: spherical k-means over their vectors, started with
/// k-means++, each track counting by its weight. Tracks without a vector are left out. Groups
/// come largest (by weight) first, each with its tracks nearest the middle first.
pub fn clusters(index: &Index, ids: &[(i64, f64)], k: usize, rng: &mut Rng) -> Vec<Vec<i64>> {
    let pts: Vec<(i64, f64, &[f32])> = ids.iter().filter_map(|&(id, w)| Some((id, w.max(1e-6), index.vector(id)?))).collect();
    let k = k.min(pts.len());
    if k == 0 {
        return Vec::new();
    }
    let total: f64 = pts.iter().map(|p| p.1).sum();
    // k-means++: each new centre drawn with a chance growing with weight and distance (1 − cos)
    // to the nearest centre so far.
    let mut centres: Vec<Vec<f32>> = Vec::with_capacity(k);
    let mut x = rng.next_f64() * total;
    let first = pts.iter().position(|p| {
        x -= p.1;
        x <= 0.0
    });
    centres.push(pts[first.unwrap_or(0)].2.to_vec());
    let mut near: Vec<f64> = pts.iter().map(|p| (1.0 - dot(p.2, &centres[0]) as f64).max(0.0)).collect();
    while centres.len() < k {
        let sum: f64 = pts.iter().zip(&near).map(|(p, d)| p.1 * d).sum();
        if sum <= 0.0 {
            break;
        }
        let mut x = rng.next_f64() * sum;
        let i = pts.iter().zip(&near).position(|(p, d)| {
            x -= p.1 * d;
            x <= 0.0
        });
        let c = pts[i.unwrap_or(pts.len() - 1)].2.to_vec();
        for (d, p) in near.iter_mut().zip(&pts) {
            *d = d.min((1.0 - dot(p.2, &c) as f64).max(0.0));
        }
        centres.push(c);
    }
    let k = centres.len();
    let mut assign = vec![0usize; pts.len()];
    for _ in 0..30 {
        let mut moved = false;
        for (i, p) in pts.iter().enumerate() {
            let best = (0..k).max_by(|&a, &b| dot(p.2, &centres[a]).total_cmp(&dot(p.2, &centres[b]))).unwrap_or(0);
            if best != assign[i] {
                assign[i] = best;
                moved = true;
            }
        }
        for (c, centre) in centres.iter_mut().enumerate() {
            let mut sum = vec![0f32; centre.len()];
            let mut any = false;
            for (p, _) in pts.iter().zip(&assign).filter(|(_, a)| **a == c) {
                any = true;
                sum.iter_mut().zip(p.2).for_each(|(s, v)| *s += v * p.1 as f32);
            }
            let norm = sum.iter().map(|v| v * v).sum::<f32>().sqrt();
            if any && norm > 1e-12 {
                *centre = sum.into_iter().map(|v| v / norm).collect();
            }
        }
        if !moved {
            break;
        }
    }
    let mut groups: Vec<(f64, Vec<(f32, i64)>)> = vec![(0.0, Vec::new()); k];
    for (p, &a) in pts.iter().zip(&assign) {
        groups[a].0 += p.1;
        groups[a].1.push((dot(p.2, &centres[a]), p.0));
    }
    groups.retain(|g| !g.1.is_empty());
    groups.sort_by(|a, b| b.0.total_cmp(&a.0));
    groups
        .into_iter()
        .map(|(_, mut m)| {
            m.sort_by(|a, b| b.0.total_cmp(&a.0));
            m.into_iter().map(|(_, id)| id).collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Features;

    /// 6 styles of 30 tracks; style s points along axis s with some noise. Artists of 5
    /// tracks, albums of 2. Tempo goes up through each style.
    fn library() -> Index {
        let mut rng = Rng::new(11);
        let dim = 16;
        let embs: Vec<Vec<f32>> = (0..180)
            .map(|id| {
                let mut v: Vec<f32> = (0..dim).map(|_| (rng.next_f64() as f32 - 0.5) * 0.6).collect();
                v[id / 30] += 2.0;
                v[dim - 1] += 5.0;
                v
            })
            .collect();
        let moods = vec![[0.5f32; 8]; 180];
        let bliss: Vec<Vec<f32>> = (0..180)
            .map(|i| {
                let mut b = vec![0f32; 20];
                b[0] = -0.4 + (i % 30) as f32 * 0.02;
                b[8] = 0.1;
                b
            })
            .collect();
        let feats: Vec<Features> = (0..180).map(|i| Features { id: i as i64, embedding: &embs[i], maest: None, moods: &moods[i], bliss: Some(&bliss[i]) }).collect();
        Index::build(&feats, false)
    }

    fn cand(id: i64, weight: f64) -> Candidate {
        Candidate { id, weight, artists: vec![id / 5], album: Some(id / 2), song: format!("song {id}") }
    }

    #[test]
    fn picks_keep_the_caps_and_follow_the_weights() {
        let cands: Vec<Candidate> = (0..180).map(|i| cand(i, if i < 30 { 20.0 } else { 1.0 })).collect();
        let caps = Caps { per_artist: 2, per_album: 1 };
        let ids = pick(&cands, 40, caps, &mut Rng::new(3));
        assert_eq!(ids.len(), 40);
        let mut artists: HashMap<i64, usize> = HashMap::new();
        let mut albums = HashSet::new();
        for id in &ids {
            *artists.entry(id / 5).or_default() += 1;
            assert!(albums.insert(id / 2), "album twice: {ids:?}");
        }
        assert!(artists.values().all(|&n| n <= 2), "{artists:?}");
        // The heavy tracks (6 artists, at most 12 tracks) are nearly all in.
        assert!(ids.iter().filter(|&&i| i < 30).count() >= 10, "{ids:?}");
        // The same draw again gives the same list; another seed a different one.
        assert_eq!(ids, pick(&cands, 40, caps, &mut Rng::new(3)));
        assert_ne!(ids, pick(&cands, 40, caps, &mut Rng::new(4)));
    }

    #[test]
    fn one_version_of_a_song() {
        let mut cands: Vec<Candidate> = (0..10).map(|i| cand(i * 10, 1.0)).collect();
        for c in &mut cands {
            c.song = "same".into();
        }
        assert_eq!(pick(&cands, 5, Caps { per_artist: 9, per_album: 9 }, &mut Rng::new(1)).len(), 1);
    }

    #[test]
    fn flow_beats_a_shuffle_and_keeps_artists_apart() {
        let ix = library();
        let w = Weights::default();
        let same = |a: i64, b: i64| a / 5 == b / 5;
        // Four tracks of each of three styles, interleaved, two per artist.
        let ids: Vec<i64> = (0..12).map(|k| [0, 60, 120][k % 3] + (k / 3) as i64 * 5 + (k as i64 % 2)).collect();
        let out = flow(&ix, &ids, &w, same);
        assert_eq!(out[0], ids[0]);
        let mut sorted = out.clone();
        sorted.sort();
        let mut want = ids.clone();
        want.sort();
        assert_eq!(sorted, want, "same tracks");
        assert!(flow_score(&ix, &out, &w, same) > flow_score(&ix, &ids, &w, same) + 0.5);
        // Styles stay together: only two changes of style along the path.
        let changes = out.windows(2).filter(|p| p[0] / 30 != p[1] / 30).count();
        assert_eq!(changes, 2, "{out:?}");
        assert!(out.windows(2).all(|p| !same(p[0], p[1])), "{out:?}");
    }

    #[test]
    fn clusters_find_the_styles() {
        let ix = library();
        let ids: Vec<(i64, f64)> = (0..90).map(|i| (i, 1.0)).collect();
        let groups = clusters(&ix, &ids, 3, &mut Rng::new(5));
        assert_eq!(groups.len(), 3);
        for g in &groups {
            let style = g[0] / 30;
            assert!(g.iter().all(|t| t / 30 == style), "{g:?}");
            assert_eq!(g.len(), 30);
        }
        // Weight decides the order: make style 2 heavy.
        let ids: Vec<(i64, f64)> = (0..90).map(|i| (i, if i >= 60 { 5.0 } else { 1.0 })).collect();
        assert_eq!(clusters(&ix, &ids, 3, &mut Rng::new(5))[0][0] / 30, 2);
    }
}
