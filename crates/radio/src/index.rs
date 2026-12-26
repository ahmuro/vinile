//! All analysed tracks in memory, for brute-force nearest-neighbour search (a few thousand
//! tracks × 1280–1536 dimensions: about a millisecond per query).
//!
//! **Which embedding.** MAEST's once nearly every track has one (it comes from a slower second
//! pass), otherwise EffNet's. The two can't be compared with each other, so a track waiting for
//! its MAEST embedding is left out of similarity until it has one; its moods and tempo are
//! there all along.
//!
//! **Hubs.** In spaces this large a few tracks end up close to almost everything and turn up
//! in every list. Similarity is therefore *mutual proximity*: how unusually close each of two
//! tracks is to the other, measured against how close each one usually is to everything (from
//! a fixed sample of the library). It halves the biggest hubs without changing how well lists
//! match artists and genres (docs/design.md, Analysis). The result is put back on the scale of a
//! centred EffNet cosine, which radio's weights were tuned on.

use std::collections::HashMap;

use crate::bliss;

/// What the index needs of one track.
pub struct Features<'a> {
    pub id: i64,
    /// Discogs-EffNet (1280).
    pub embedding: &'a [f32],
    /// MAEST (1536), once the second pass has done this track.
    pub maest: Option<&'a [f32]>,
    pub moods: &'a [f32],
    pub bliss: Option<&'a [f32]>,
}

/// The embedding similarity is measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    EffNet,
    Maest,
}

/// MAEST takes over once this share of analysed tracks has it.
const MAEST_COVERAGE: f64 = 0.9;
/// Tracks each track is compared with for its usual closeness.
const SAMPLE: usize = 256;
/// Similarities are `SCALE · z`: the spread of centred EffNet cosines between tracks (0.18 on
/// a 2,800-track library), so they read like the cosines radio was tuned on, whichever model.
const SCALE: f64 = 0.18;

pub struct Index {
    space: Space,
    dim: usize,
    /// Every analysed track.
    ids: Vec<i64>,
    row_of: HashMap<i64, usize>,
    moods: Vec<[f32; 8]>,
    /// (BPM, mean loudness) from bliss, when known.
    pace: Vec<Option<(f32, f32)>>,
    /// Spread of mean loudness across the library (for "how big is this jump").
    loudness_sd: f32,
    /// The tracks with a vector in `space`, and where each is in `vecs`.
    vids: Vec<i64>,
    vrow_of: HashMap<i64, usize>,
    /// `n × dim`: each embedding minus the mean, scaled to unit length. Cosine similarity is
    /// then a dot product, and the shared "this is music" component no longer makes everything
    /// look alike.
    vecs: Vec<f32>,
    /// Each vector's usual closeness: mean and spread of its cosine to the sample.
    usual: Vec<(f32, f32)>,
    /// Rows of `vecs` in the sample.
    sample: Vec<usize>,
}

fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 1e-12 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

/// In eight lanes, which the compiler turns into vector instructions (a plain running sum
/// can't be reordered, so it stays one multiply-add at a time).
pub(crate) fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (ca, ra) = a.as_chunks::<8>();
    let (cb, rb) = b.as_chunks::<8>();
    let mut acc = [0f32; 8];
    for (x, y) in ca.iter().zip(cb) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    acc.iter().sum::<f32>() + ra.iter().zip(rb).map(|(x, y)| x * y).sum::<f32>()
}

/// The complementary error function (Numerical Recipes' `erfcc`: relative error below 1.2e-7
/// everywhere, so far tails keep their order).
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let p = -z * z - 1.265_512_23
        + t * (1.000_023_68
            + t * (0.374_091_96 + t * (0.096_784_18 + t * (-0.186_288_06 + t * (0.278_868_07 + t * (-1.135_203_98 + t * (1.488_515_87 + t * (-0.822_152_23 + t * 0.170_872_77))))))));
    let r = t * p.exp();
    if x >= 0.0 { r } else { 2.0 - r }
}

/// P(Z > x) for a standard normal Z.
fn upper_tail(x: f64) -> f64 {
    0.5 * erfc(x / std::f64::consts::SQRT_2)
}

/// The standard normal quantile (Acklam's approximation, relative error 1.2e-9).
fn quantile(p: f64) -> f64 {
    const A: [f64; 6] = [-3.969_683_028_665_376e1, 2.209_460_984_245_205e2, -2.759_285_104_469_687e2, 1.383_577_518_672_69e2, -3.066_479_806_614_716e1, 2.506_628_277_459_239];
    const B: [f64; 5] = [-5.447_609_879_822_406e1, 1.615_858_368_580_409e2, -1.556_989_798_598_866e2, 6.680_131_188_771_972e1, -1.328_068_155_288_572e1];
    const C: [f64; 6] = [-7.784_894_002_430_293e-3, -3.223_964_580_411_365e-1, -2.400_758_277_161_838, -2.549_732_539_343_734, 4.374_664_141_464_968, 2.938_163_982_698_783];
    const D: [f64; 4] = [7.784_695_709_041_462e-3, 3.224_671_290_700_398e-1, 2.445_134_137_142_996, 3.754_408_661_907_416];
    let p = p.clamp(1e-300, 1.0 - 1e-16);
    let tail = |q: f64| (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5]) / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0);
    if p < 0.024_25 {
        tail((-2.0 * p.ln()).sqrt())
    } else if p <= 1.0 - 0.024_25 {
        let q = p - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        -tail((-2.0 * (1.0 - p).ln()).sqrt())
    }
}

/// Mutual proximity of two vectors at cosine `c`, each with its usual closeness (mean, spread):
/// the probability that neither is usually this close to anything, back on a cosine scale.
fn mutual(c: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    // Each one's share of the library less close to it than the other is: 1 − tail.
    let ta = upper_tail(((c - a.0) / a.1) as f64);
    let tb = upper_tail(((c - b.0) / b.1) as f64);
    // 1 − √((1 − ta)(1 − tb)), without losing tiny tails to rounding.
    let t = (ta + tb - ta * tb) / (1.0 + ((1.0 - ta) * (1.0 - tb)).sqrt());
    (-quantile(t) * SCALE) as f32
}

impl Index {
    /// The index over `items` (all analysed tracks). `maest`: MAEST is wanted (it is used once
    /// nearly every track has it).
    pub fn build(items: &[Features], maest: bool) -> Index {
        let items: Vec<&Features> = items.iter().filter(|f| !f.embedding.is_empty()).collect();
        let with_maest = items.iter().filter(|f| f.maest.is_some_and(|m| !m.is_empty())).count();
        let space = if maest && with_maest > 0 && with_maest as f64 >= MAEST_COVERAGE * items.len() as f64 { Space::Maest } else { Space::EffNet };
        let vector = |f: &Features| -> Option<Vec<f32>> {
            match space {
                Space::EffNet => Some(f.embedding.to_vec()),
                Space::Maest => f.maest.map(<[f32]>::to_vec),
            }
        };
        let mut raw: Vec<(i64, Vec<f32>)> = items.iter().filter_map(|f| Some((f.id, vector(f)?))).collect();
        let dim = raw.first().map_or(0, |(_, v)| v.len());
        // One vector with a NaN in it (saved before analysis refused them) would make the mean
        // NaN, and with it every other track's vector.
        raw.retain(|(_, v)| v.len() == dim && dim > 0 && v.iter().all(|x| x.is_finite()));
        let n = raw.len();
        let mut mean = vec![0f64; dim];
        for (_, v) in &raw {
            for (m, x) in mean.iter_mut().zip(v) {
                *m += *x as f64;
            }
        }
        let mean: Vec<f32> = mean.iter().map(|m| (m / n.max(1) as f64) as f32).collect();
        let mut vecs = Vec::with_capacity(n * dim);
        for (_, v) in &raw {
            let start = vecs.len();
            vecs.extend(v.iter().zip(&mean).map(|(x, m)| x - m));
            normalize(&mut vecs[start..]);
        }
        let vids: Vec<i64> = raw.iter().map(|(id, _)| *id).collect();
        let vrow_of = vids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let sample: Vec<usize> = if n <= SAMPLE { (0..n).collect() } else { (0..SAMPLE).map(|i| i * (n - 1) / (SAMPLE - 1)).collect() };

        let moods = items
            .iter()
            .map(|f| {
                let mut m = [0f32; 8];
                for (d, s) in m.iter_mut().zip(f.moods) {
                    *d = *s;
                }
                m
            })
            .collect();
        let pace: Vec<Option<(f32, f32)>> = items
            .iter()
            .map(|f| f.bliss.filter(|b| b.len() > bliss::MEAN_LOUDNESS && b.iter().all(|x| x.is_finite())).map(|b| (bliss::bpm(b[bliss::TEMPO]), b[bliss::MEAN_LOUDNESS])))
            .collect();
        let louds: Vec<f32> = pace.iter().flatten().map(|p| p.1).collect();
        let lm = louds.iter().sum::<f32>() / louds.len().max(1) as f32;
        let loudness_sd = (louds.iter().map(|l| (l - lm).powi(2)).sum::<f32>() / louds.len().max(1) as f32).sqrt().max(1e-3);
        let ids: Vec<i64> = items.iter().map(|f| f.id).collect();
        let row_of = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let mut ix = Index { space, dim, ids, row_of, moods, pace, loudness_sd, vids, vrow_of, vecs, usual: Vec::new(), sample };
        ix.usual = (0..n).map(|r| ix.usual_closeness(ix.row(r), Some(r))).collect();
        ix
    }

    fn row(&self, r: usize) -> &[f32] {
        &self.vecs[r * self.dim..(r + 1) * self.dim]
    }

    /// Mean and spread of `q`'s cosine to the sample (leaving out row `own`).
    fn usual_closeness(&self, q: &[f32], own: Option<usize>) -> (f32, f32) {
        let cs: Vec<f64> = self.sample.iter().filter(|r| Some(**r) != own).map(|r| dot(q, self.row(*r)) as f64).collect();
        let n = cs.len().max(1) as f64;
        let m = cs.iter().sum::<f64>() / n;
        let sd = (cs.iter().map(|c| (c - m).powi(2)).sum::<f64>() / n).sqrt();
        (m as f32, sd.max(1e-3) as f32)
    }

    pub fn space(&self) -> Space {
        self.space
    }

    /// Analysed tracks.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Tracks similarity knows (with a vector in [`Self::space`]).
    pub fn vectors(&self) -> usize {
        self.vids.len()
    }

    /// The track is analysed (moods, tempo).
    pub fn contains(&self, id: i64) -> bool {
        self.row_of.contains_key(&id)
    }

    /// The track takes part in similarity (it may still wait for its MAEST embedding).
    pub fn has_vector(&self, id: i64) -> bool {
        self.vrow_of.contains_key(&id)
    }

    pub fn ids(&self) -> &[i64] {
        &self.ids
    }

    /// The track's centred, unit-length vector.
    pub fn vector(&self, id: i64) -> Option<&[f32]> {
        self.vrow_of.get(&id).map(|&r| self.row(r))
    }

    pub fn moods(&self, id: i64) -> Option<&[f32; 8]> {
        self.row_of.get(&id).map(|&r| &self.moods[r])
    }

    /// Tempo in BPM, from bliss.
    pub fn bpm(&self, id: i64) -> Option<f32> {
        self.row_of.get(&id).and_then(|&r| self.pace[r]).map(|p| p.0)
    }

    /// The direction several tracks share: the mean of their vectors, unit length. `None`
    /// when none of them has a vector.
    pub fn centroid(&self, ids: &[i64]) -> Option<Vec<f32>> {
        let mut c = vec![0f32; self.dim];
        let mut n = 0;
        for v in ids.iter().filter_map(|id| self.vector(*id)) {
            c.iter_mut().zip(v).for_each(|(a, b)| *a += b);
            n += 1;
        }
        if n == 0 {
            return None;
        }
        normalize(&mut c);
        Some(c)
    }

    /// Plain cosine of two tracks' vectors (for "the same recording": near 1 in any model).
    pub fn cos(&self, a: i64, b: i64) -> Option<f32> {
        Some(dot(self.vector(a)?, self.vector(b)?))
    }

    /// How alike two tracks sound (mutual proximity, on a cosine scale).
    pub fn sim(&self, a: i64, b: i64) -> Option<f32> {
        let (ra, rb) = (*self.vrow_of.get(&a)?, *self.vrow_of.get(&b)?);
        Some(mutual(dot(self.row(ra), self.row(rb)), self.usual[ra], self.usual[rb]))
    }

    /// The `k` tracks closest to `q` (unit length, in the index's space), best first,
    /// leaving out those `skip` rejects.
    pub fn nearest(&self, q: &[f32], k: usize, skip: impl Fn(i64) -> bool) -> Vec<(i64, f32)> {
        let usual = self.usual_closeness(q, None);
        self.top(q, usual, k, skip)
    }

    fn top(&self, q: &[f32], usual: (f32, f32), k: usize, skip: impl Fn(i64) -> bool) -> Vec<(i64, f32)> {
        let mut all: Vec<(i64, f32)> = self
            .vids
            .iter()
            .enumerate()
            .filter(|(_, id)| !skip(**id))
            .map(|(r, id)| (*id, mutual(dot(q, self.row(r)), usual, self.usual[r])))
            .collect();
        let k = k.min(all.len());
        if k == 0 {
            return Vec::new();
        }
        all.select_nth_unstable_by(k - 1, |a, b| b.1.total_cmp(&a.1));
        all.truncate(k);
        all.sort_by(|a, b| b.1.total_cmp(&a.1));
        all
    }

    /// Tracks that sound like `id` ("Similar in your library").
    pub fn similar(&self, id: i64, k: usize, skip: impl Fn(i64) -> bool) -> Vec<(i64, f32)> {
        let Some(&r) = self.vrow_of.get(&id) else { return Vec::new() };
        self.top(self.row(r), self.usual[r], k, |t| t == id || skip(t))
    }

    /// Groups (artists…) that sound like group `target`, by the centroid of their tracks.
    ///
    /// Each group's similarity is weighted by n/(n+2) for its n tracks with a vector: one track
    /// says little about how an artist sounds, and without this a single track that happens to
    /// land near the target outranks an artist with twenty that clearly belongs there.
    pub fn similar_groups(&self, groups: &[(i64, Vec<i64>)], target: i64, k: usize) -> Vec<(i64, f32)> {
        let Some(q) = groups.iter().find(|g| g.0 == target).and_then(|g| self.centroid(&g.1)) else { return Vec::new() };
        let qu = self.usual_closeness(&q, None);
        let mut out: Vec<(i64, f32)> = groups
            .iter()
            .filter(|g| g.0 != target)
            .filter_map(|g| {
                let c = self.centroid(&g.1)?;
                let n = g.1.iter().filter(|t| self.has_vector(**t)).count() as f32;
                Some((g.0, mutual(dot(&q, &c), qu, self.usual_closeness(&c, None)) * n / (n + 2.0)))
            })
            .collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        out.truncate(k);
        out
    }

    /// How well `b` follows `a` (0..1): close tempo (counting half and double time as close)
    /// and no big jump in loudness. 0.5 when bliss has nothing to say.
    pub fn smoothness(&self, a: i64, b: i64) -> f32 {
        let (Some(&ra), Some(&rb)) = (self.row_of.get(&a), self.row_of.get(&b)) else { return 0.5 };
        let (Some((ta, la)), Some((tb, lb))) = (self.pace[ra], self.pace[rb]) else { return 0.5 };
        let tempo = if ta > 1.0 && tb > 1.0 {
            let d = [0.5f32, 1.0, 2.0].iter().map(|k| (tb * k / ta).ln().abs()).fold(f32::MAX, f32::min);
            (-(d / 0.08).powi(2)).exp()
        } else {
            0.5
        };
        let loud = (-((lb - la) / self.loudness_sd).powi(2) / 2.0).exp();
        0.5 * tempo + 0.5 * loud
    }

    /// How alike two tracks' moods are (0..1).
    pub fn mood_continuity(&self, a: i64, b: i64) -> f32 {
        match (self.moods(a), self.moods(b)) {
            (Some(x), Some(y)) => 1.0 - x.iter().zip(y).map(|(p, q)| (p - q).abs()).sum::<f32>() / 8.0,
            _ => 0.5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rng;

    #[test]
    fn normal_functions() {
        assert!((upper_tail(0.0) - 0.5).abs() < 1e-7);
        assert!((upper_tail(1.959_964) - 0.025).abs() < 1e-7);
        // Far tails keep their size (no rounding to 0 or 1).
        assert!((upper_tail(8.0) / 6.220_960_574e-16 - 1.0).abs() < 1e-5);
        assert!((quantile(0.975) - 1.959_964).abs() < 1e-6);
        assert!((quantile(1e-20) + 9.262_340_089).abs() < 1e-5);
        for p in [1e-12, 0.01, 0.3, 0.5, 0.8, 0.999] {
            assert!((upper_tail(-quantile(p)) - p).abs() / p < 1e-5, "{p}");
        }
    }

    #[test]
    fn mutual_proximity_orders_without_ties() {
        let usual = (0.0, 0.18);
        // Closer is more similar, all the way to identical, with no ties among the closest.
        let s: Vec<f32> = [0.2f32, 0.5, 0.8, 0.95, 0.99, 1.0].iter().map(|c| mutual(*c, usual, usual)).collect();
        assert!(s.windows(2).all(|w| w[0] < w[1]), "{s:?}");
        // On a cosine-like scale: an average pair is near 0.
        assert!(mutual(0.0, usual, usual).abs() < 0.2);
        // A track close to everything (a hub) counts for less at the same cosine.
        assert!(mutual(0.6, (0.3, 0.18), usual) < mutual(0.6, usual, usual));
    }

    fn gaussian(rng: &mut Rng) -> f32 {
        (0..6).map(|_| rng.next_f64() as f32).sum::<f32>() - 3.0
    }

    /// Random tracks in many dimensions.
    fn random_library(n: usize, dim: usize) -> (Vec<Vec<f32>>, Vec<[f32; 8]>) {
        let mut rng = Rng::new(7);
        let embs = (0..n).map(|_| (0..dim).map(|_| gaussian(&mut rng)).collect()).collect();
        (embs, vec![[0.5; 8]; n])
    }

    /// Real embeddings put most of their variance in a few directions; that, not the
    /// dimension, is what makes hubs (random tracks with the spread of dimension k falling as
    /// 1/√k: the biggest hub in about 60 lists of 10 by cosine, the average in 10).
    fn uneven_library(n: usize, dim: usize) -> (Vec<Vec<f32>>, Vec<[f32; 8]>) {
        let mut rng = Rng::new(3);
        let embs = (0..n).map(|_| (0..dim).map(|k| gaussian(&mut rng) / ((k + 1) as f32).sqrt()).collect()).collect();
        (embs, vec![[0.5; 8]; n])
    }

    #[test]
    fn hubs_shrink() {
        let n = 600;
        let (embs, moods) = uneven_library(n, 64);
        let feats: Vec<Features> = (0..n).map(|i| Features { id: i as i64, embedding: &embs[i], maest: None, moods: &moods[i], bliss: None }).collect();
        let ix = Index::build(&feats, false);
        let (mut by_cos, mut by_mp) = (vec![0usize; n], vec![0usize; n]);
        for q in 0..n as i64 {
            let v = ix.vector(q).unwrap();
            let mut c: Vec<(i64, f32)> = (0..n as i64).filter(|t| *t != q).map(|t| (t, dot(v, ix.vector(t).unwrap()))).collect();
            c.sort_by(|a, b| b.1.total_cmp(&a.1));
            c.iter().take(10).for_each(|(t, _)| by_cos[*t as usize] += 1);
            ix.similar(q, 10, |_| false).iter().for_each(|(t, _)| by_mp[*t as usize] += 1);
        }
        let (mc, mm) = (*by_cos.iter().max().unwrap(), *by_mp.iter().max().unwrap());
        assert!(mc >= 40 && mm * 2 < mc, "biggest hub: {mc} lists by cosine, {mm} by mutual proximity");
    }

    #[test]
    fn maest_takes_over_once_nearly_everything_has_it() {
        let (embs, moods) = random_library(100, 16);
        let maest: Vec<Vec<f32>> = embs.iter().map(|e| e.iter().rev().copied().collect()).collect();
        let feats = |with: usize| -> Vec<Features> {
            (0..100).map(|i| Features { id: i as i64, embedding: &embs[i], maest: (i < with).then(|| &maest[i][..]), moods: &moods[i], bliss: None }).collect()
        };
        let ix = Index::build(&feats(80), true);
        assert_eq!((ix.space(), ix.vectors()), (Space::EffNet, 100));
        let ix = Index::build(&feats(95), true);
        assert_eq!((ix.space(), ix.vectors(), ix.len()), (Space::Maest, 95, 100));
        // A track still waiting: analysed (moods), not in similarity yet.
        assert!(ix.contains(97) && !ix.has_vector(97) && ix.moods(97).is_some());
        assert!(ix.similar(97, 5, |_| false).is_empty());
        assert!(ix.similar(3, 5, |_| false).iter().all(|(t, _)| *t < 95));
        // Not wanted: EffNet.
        assert_eq!(Index::build(&feats(100), false).space(), Space::EffNet);
    }

    #[test]
    fn one_track_with_no_numbers_does_not_spoil_the_rest() {
        let (mut embs, moods) = random_library(50, 16);
        let bliss = vec![0.3f32; bliss::MEAN_LOUDNESS + 1];
        let mut bad_bliss = bliss.clone();
        bad_bliss[bliss::MEAN_LOUDNESS] = f32::NAN;
        embs[7][3] = f32::NAN;
        let feats: Vec<Features> =
            (0..50).map(|i| Features { id: i as i64, embedding: &embs[i], maest: None, moods: &moods[i], bliss: Some(if i == 9 { &bad_bliss } else { &bliss }) }).collect();
        let ix = Index::build(&feats, false);
        assert_eq!((ix.vectors(), ix.has_vector(7), ix.bpm(9)), (49, false, None));
        assert!(ix.loudness_sd.is_finite() && ix.bpm(8).is_some());
        let near = ix.similar(1, 10, |_| false);
        assert!(near.len() == 10 && near.iter().all(|(t, s)| *t != 7 && s.is_finite()), "{near:?}");
    }
}
