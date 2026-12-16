//! Radio: an endless list that keeps sounding like its seed, follows where listening goes,
//! learns from skips and likes, and keeps a few rules so it never feels stuck (docs/design.md, Radio and similar tracks).

use std::collections::{HashMap, HashSet};

use crate::{Index, Rng};

/// What the rules need to know about a track besides its sound.
#[derive(Debug, Clone, Default)]
pub struct TrackMeta {
    pub artists: Vec<i64>,
    pub album: Option<i64>,
    /// Normalised "title + artist" without version marks ("Remastered 2009", "- Live"), so
    /// two versions of one song count as the same song.
    pub song_key: String,
}

/// Tuning (Settings → Analysis → Radio, advanced).
#[derive(Debug, Clone, Copy)]
pub struct Weights {
    /// How much the seed counts against where listening has gone (0..1).
    pub seed: f32,
    /// Smooth transitions: close tempo and loudness.
    pub smooth: f32,
    /// Keeping the mood of the track before.
    pub mood: f32,
    /// Variety: how freely the next track is picked among the best ones (0: always the best).
    pub temperature: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Weights { seed: 0.6, smooth: 0.15, mood: 0.1, temperature: 0.04 }
    }
}

const CANDIDATES: usize = 150;
const SAMPLE_FROM: usize = 20;
const RECENT: usize = 5;
const ARTIST_GAP: usize = 5;
const ALBUM_WINDOW: usize = 20;
const ALBUM_MAX: usize = 2;
const NEAR_DUPLICATE: f32 = 0.985;

pub struct Radio {
    /// Where the radio started (unit length); skips and likes move it.
    seed: Vec<f32>,
    seed_tracks: Vec<i64>,
    skipped: Vec<i64>,
    rng: Rng,
}

fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 1e-12 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

impl Radio {
    /// A radio for these tracks (one track, an album, an artist…). `None` if none of them is
    /// analysed.
    pub fn new(index: &Index, seed_tracks: &[i64], rng_seed: u64) -> Option<Radio> {
        let seed = index.centroid(seed_tracks)?;
        let seed_tracks = seed_tracks.iter().copied().filter(|t| index.contains(*t)).collect();
        Some(Radio { seed, seed_tracks, skipped: Vec::new(), rng: Rng::new(rng_seed) })
    }

    /// The track to start with: the seed itself for a single track, otherwise one of the seed
    /// tracks (not one in `avoid`, if possible).
    pub fn first_track(&mut self, avoid: &HashSet<i64>) -> Option<i64> {
        let fresh: Vec<i64> = self.seed_tracks.iter().copied().filter(|t| !avoid.contains(t)).collect();
        let pool = if fresh.is_empty() { &self.seed_tracks } else { &fresh };
        if pool.is_empty() {
            return None;
        }
        Some(pool[self.rng.below(pool.len())])
    }

    /// A skip pushes the radio away from that sound, and similar tracks rank lower for the rest
    /// of the session.
    pub fn skipped(&mut self, index: &Index, id: i64) {
        if let Some(v) = index.vector(id) {
            self.seed.iter_mut().zip(v).for_each(|(s, x)| *s -= 0.3 * x);
            normalize(&mut self.seed);
            self.skipped.push(id);
        }
    }

    /// A like pulls the radio toward that sound.
    pub fn liked(&mut self, index: &Index, id: i64) {
        if let Some(v) = index.vector(id) {
            self.seed.iter_mut().zip(v).for_each(|(s, x)| *s += 0.3 * x);
            normalize(&mut self.seed);
        }
    }

    /// The next `n` tracks after `history` (this session's tracks, oldest first; the playing
    /// one last). `exclude`: never pick (played lately, already queued…). `skips`: which
    /// history tracks were skipped (they don't steer the radio).
    pub fn upcoming(
        &mut self,
        index: &Index,
        history: &[i64],
        exclude: &HashSet<i64>,
        meta: &dyn Fn(i64) -> TrackMeta,
        n: usize,
        w: &Weights,
    ) -> Vec<i64> {
        let skipped: HashSet<i64> = self.skipped.iter().copied().collect();
        // Where listening is now: the last few tracks that weren't skipped.
        let recent: Vec<i64> = history.iter().rev().filter(|t| !skipped.contains(t)).take(RECENT).copied().collect();
        let mut query = self.seed.clone();
        if let Some(r) = index.centroid(&recent) {
            query.iter_mut().zip(&r).for_each(|(q, x)| *q = w.seed * *q + (1.0 - w.seed) * x);
            normalize(&mut query);
        }
        let banned = |t: i64| exclude.contains(&t) || history.contains(&t) || skipped.contains(&t);
        let mut pool = index.nearest(&query, CANDIDATES, banned);
        if pool.len() < n * 4 {
            pool = index.nearest(&query, index.len(), banned);
        }

        let mut metas: HashMap<i64, TrackMeta> = HashMap::new();
        let meta_of = |t: i64, metas: &mut HashMap<i64, TrackMeta>| -> TrackMeta { metas.entry(t).or_insert_with(|| meta(t)).clone() };
        let mut seq: Vec<i64> = history.to_vec();
        let mut song_keys: HashSet<String> = seq.iter().map(|t| meta_of(*t, &mut metas).song_key).filter(|k| !k.is_empty()).collect();
        let mut out = Vec::new();
        while out.len() < n {
            let prev = seq.last().copied();
            let mut picked = None;
            // The rules, relaxed step by step only if nothing is left.
            for level in 0..4 {
                let artist_gap = [ARTIST_GAP, ARTIST_GAP, 2, 0][level];
                let album_cap = level < 1;
                let mut scored: Vec<(i64, f32)> = Vec::new();
                for &(c, sim) in &pool {
                    if seq.contains(&c) {
                        continue;
                    }
                    let m = meta_of(c, &mut metas);
                    if !m.song_key.is_empty() && song_keys.contains(&m.song_key) {
                        continue;
                    }
                    let recent_artists = seq.iter().rev().take(artist_gap);
                    let mut clash = false;
                    for t in recent_artists {
                        if meta_of(*t, &mut metas).artists.iter().any(|a| m.artists.contains(a)) {
                            clash = true;
                            break;
                        }
                    }
                    if clash {
                        continue;
                    }
                    if album_cap && m.album.is_some() {
                        let same = seq.iter().rev().take(ALBUM_WINDOW).filter(|t| meta_of(**t, &mut metas).album == m.album).count();
                        if same >= ALBUM_MAX {
                            continue;
                        }
                    }
                    if seq.iter().rev().take(50).any(|t| index.cos(*t, c).is_some_and(|x| x > NEAR_DUPLICATE)) {
                        continue;
                    }
                    let mut score = sim;
                    if let Some(p) = prev {
                        score += w.smooth * index.smoothness(p, c) + w.mood * index.mood_continuity(p, c);
                    }
                    // Sounds like something skipped: lower, the closer the more.
                    let near_skip = self.skipped.iter().filter_map(|s| index.sim(*s, c)).fold(0f32, f32::max);
                    score -= 2.0 * (near_skip - 0.75).max(0.0);
                    scored.push((c, score));
                }
                if scored.is_empty() {
                    continue;
                }
                scored.sort_by(|a, b| b.1.total_cmp(&a.1));
                scored.truncate(SAMPLE_FROM);
                picked = Some(self.sample(&scored, w.temperature));
                break;
            }
            let Some(c) = picked else { break };
            let k = meta_of(c, &mut metas).song_key;
            if !k.is_empty() {
                song_keys.insert(k);
            }
            seq.push(c);
            out.push(c);
        }
        out
    }

    /// Pick among the best: softmax over score / temperature.
    fn sample(&mut self, scored: &[(i64, f32)], temperature: f32) -> i64 {
        if temperature <= 1e-6 {
            return scored[0].0;
        }
        let top = scored[0].1;
        let weights: Vec<f64> = scored.iter().map(|(_, s)| (((s - top) / temperature) as f64).exp()).collect();
        let total: f64 = weights.iter().sum();
        let mut r = self.rng.next_f64() * total;
        for (i, wt) in weights.iter().enumerate() {
            r -= wt;
            if r <= 0.0 {
                return scored[i].0;
            }
        }
        scored[scored.len() - 1].0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Features;

    /// 6 "styles" of 30 tracks each; style s points along axis s with some noise. 6 artists
    /// per style (5 tracks each), albums of 2 tracks.
    fn library() -> (Index, HashMap<i64, TrackMeta>) {
        let mut rng = Rng::new(7);
        let dim = 16;
        let mut embs = Vec::new();
        let mut metas = HashMap::new();
        for id in 0..180i64 {
            let style = (id / 30) as usize;
            let mut v: Vec<f32> = (0..dim).map(|_| (rng.next_f64() as f32 - 0.5) * 0.6).collect();
            v[style] += 2.0;
            v[dim - 1] += 5.0; // a shared component the centring removes
            embs.push(v);
            metas.insert(id, TrackMeta { artists: vec![id / 5], album: Some(id / 2), song_key: format!("song {id}") });
        }
        let moods = vec![[0.5f32; 8]; 180];
        let bliss: Vec<Vec<f32>> = (0..180).map(|i| { let mut b = vec![0f32; 20]; b[0] = -0.2 + (i % 7) as f32 * 0.01; b[8] = 0.1; b }).collect();
        let feats: Vec<Features> = (0..180).map(|i| Features { id: i as i64, embedding: &embs[i], maest: None, moods: &moods[i], bliss: Some(&bliss[i]) }).collect();
        (Index::build(&feats, false), metas)
    }

    #[test]
    fn similar_tracks_share_the_style() {
        let (ix, _) = library();
        let sim = ix.similar(35, 10, |_| false);
        assert_eq!(sim.len(), 10);
        assert!(sim.iter().all(|(t, _)| t / 30 == 1), "{sim:?}");
        assert!(!sim.iter().any(|(t, _)| *t == 35));
    }

    #[test]
    fn one_track_says_less_than_a_whole_catalogue() {
        let (ix, _) = library();
        // Target: an artist of style 1. A lone track of style 1 against another artist of
        // style 1 with five tracks: the five-track artist comes first.
        let groups = vec![(100, (30..35).collect::<Vec<i64>>()), (101, vec![36]), (102, (40..45).collect()), (103, (90..95).collect())];
        let sim = ix.similar_groups(&groups, 100, 3);
        assert_eq!(sim[0].0, 102, "{sim:?}");
        assert_eq!(sim.last().unwrap().0, 103, "{sim:?}");
    }

    #[test]
    fn radio_follows_the_seed_and_keeps_the_rules() {
        let (ix, metas) = library();
        let meta = |t: i64| metas[&t].clone();
        let mut r = Radio::new(&ix, &[65], 1).unwrap();
        let mut history = vec![65];
        let exclude: HashSet<i64> = [66, 67].into_iter().collect();
        for _ in 0..12 {
            let next = r.upcoming(&ix, &history, &exclude, &meta, 5, &Weights::default());
            assert_eq!(next.len(), 5);
            history.push(next[0]);
        }
        // Stays in the seed's style.
        assert!(history.iter().all(|t| *t / 30 == 2), "{history:?}");
        // Never repeats, never picks an excluded track.
        let set: HashSet<_> = history.iter().collect();
        assert_eq!(set.len(), history.len());
        assert!(!history.iter().any(|t| exclude.contains(t)));
        // No artist twice within 5 tracks.
        for w in history.windows(5) {
            let artists: HashSet<i64> = w.iter().map(|t| metas[t].artists[0]).collect();
            assert_eq!(artists.len(), 5, "{w:?}");
        }
        // At most 2 per album within 20.
        for w in history.windows(20.min(history.len())) {
            let mut per: HashMap<i64, usize> = HashMap::new();
            for t in w {
                *per.entry(metas[t].album.unwrap()).or_default() += 1;
            }
            assert!(per.values().all(|&c| c <= 2));
        }
    }

    #[test]
    fn duplicates_of_a_song_are_left_out() {
        let (ix, mut metas) = library();
        // Every track of style 1 is "the same song".
        for t in 30..60 {
            metas.get_mut(&t).unwrap().song_key = "one song".into();
        }
        let meta = |t: i64| metas[&t].clone();
        let mut r = Radio::new(&ix, &[31], 3).unwrap();
        let next = r.upcoming(&ix, &[31], &HashSet::new(), &meta, 5, &Weights::default());
        assert!(next.iter().all(|t| !(30..60).contains(t)), "{next:?}");
    }

    #[test]
    fn skips_push_the_radio_away() {
        let (ix, metas) = library();
        let meta = |t: i64| metas[&t].clone();
        // Seeded between styles 0 and 1.
        let mut r = Radio::new(&ix, &[1, 2, 31, 32], 5).unwrap();
        for t in [3, 4, 5, 6] {
            r.skipped(&ix, t);
        }
        let next = r.upcoming(&ix, &[], &HashSet::new(), &meta, 5, &Weights::default());
        let style0 = next.iter().filter(|t| *t / 30 == 0).count();
        assert!(style0 <= 1, "after skipping style 0 it should lean to style 1: {next:?}");
    }

    #[test]
    fn deterministic_for_a_seed() {
        let (ix, metas) = library();
        let meta = |t: i64| metas[&t].clone();
        let a = Radio::new(&ix, &[100], 9).unwrap().upcoming(&ix, &[100], &HashSet::new(), &meta, 5, &Weights::default());
        let b = Radio::new(&ix, &[100], 9).unwrap().upcoming(&ix, &[100], &HashSet::new(), &meta, 5, &Weights::default());
        assert_eq!(a, b);
    }

    #[test]
    fn small_libraries_relax_the_rules_instead_of_stopping() {
        let (ix, _) = library();
        // Every track by one artist on one album.
        let meta = |t: i64| TrackMeta { artists: vec![1], album: Some(1), song_key: format!("{t}") };
        let mut r = Radio::new(&ix, &[10], 2).unwrap();
        let next = r.upcoming(&ix, &[10], &HashSet::new(), &meta, 5, &Weights::default());
        assert_eq!(next.len(), 5);
    }
}
