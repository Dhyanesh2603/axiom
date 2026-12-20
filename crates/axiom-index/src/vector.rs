//! Frame-aware Metric/Vector Approximate Nearest-Neighbor (ANN) index
//! using deterministic 8-bit random-hyperplane LSH with exact fallback for small candidate sets.

use std::collections::{BTreeMap, BTreeSet};

use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, Literal, RoleId};

const LSH_BITS: usize = 8;

/// Distance/similarity metric used when querying [`VectorIndex`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistanceMetric {
    /// Higher score is better (`[-1.0, 1.0]`).
    Cosine,
    /// Lower distance is better (`>= 0.0`).
    Euclidean,
}

/// Stored embedding entry bound to an immutable [`AssertionId`].
#[derive(Debug, Clone)]
pub struct VectorEntry {
    pub aid: AssertionId,
    pub entity: Option<Identity>,
    pub vec: Vec<f32>,
    pub norm: f32,
}

impl PartialEq for VectorEntry {
    fn eq(&self, other: &Self) -> bool {
        self.aid == other.aid
            && self.entity == other.entity
            && self.norm.to_bits() == other.norm.to_bits()
            && self.vec.len() == other.vec.len()
            && self
                .vec
                .iter()
                .zip(&other.vec)
                .all(|(a, b)| a.to_bits() == b.to_bits())
    }
}

impl Eq for VectorEntry {}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RoleVectorBucket {
    entries: Vec<VectorEntry>,
    /// 8-bit LSH bucket -> indices into `entries`.
    lsh_buckets: BTreeMap<u8, Vec<usize>>,
}

/// Per-`(KindId, RoleId)` vector index supporting Frame-filtered ANN/exact nearest-neighbor queries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VectorIndex {
    buckets: BTreeMap<(KindId, RoleId), RoleVectorBucket>,
    total_vectors: usize,
}

impl VectorIndex {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.total_vectors
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.total_vectors == 0
    }

    /// Indexes every `VecF32` literal bound in `assertion`.
    pub fn insert(&mut self, assertion: &Assertion, subject_role: RoleId) {
        if assertion.op != AssertionOp::Assert {
            return;
        }
        let entity = assertion
            .bindings
            .get(&subject_role)
            .and_then(|a| a.as_ref_id())
            .or_else(|| assertion.bindings.values().find_map(|a| a.as_ref_id()));

        for (&role, atom) in &assertion.bindings {
            let Atom::Lit(Literal::VecF32(raw_vec)) = atom else {
                continue;
            };
            let vec: Vec<f32> = raw_vec.iter().map(|c| c.get()).collect();
            if vec.is_empty() {
                continue;
            }
            let norm = l2_norm(&vec);
            let hash = lsh_signature(&vec);
            let bucket = self.buckets.entry((assertion.kind, role)).or_default();
            let idx = bucket.entries.len();
            bucket.entries.push(VectorEntry {
                aid: assertion.aid,
                entity,
                vec,
                norm,
            });
            bucket.lsh_buckets.entry(hash).or_default().push(idx);
            self.total_vectors += 1;
        }
    }

    /// Returns up to `k` visible nearest-neighbor `(AssertionId, Option<Identity>, score)` matches.
    ///
    /// Uses deterministic 8-bit random-hyperplane LSH buckets (query bucket + Hamming-1 neighbors)
    /// and falls back cleanly to exact scan over matching-dimension entries whenever fewer than
    /// `4 * k` visible candidates appear in the probed buckets.
    pub fn search_filtered<F>(
        &self,
        kind: KindId,
        role: RoleId,
        query: &[f32],
        k: usize,
        metric: DistanceMetric,
        is_visible: F,
    ) -> Vec<(AssertionId, Option<Identity>, f32)>
    where
        F: Fn(AssertionId) -> bool,
    {
        if k == 0 || query.is_empty() {
            return Vec::new();
        }
        let Some(bucket) = self.buckets.get(&(kind, role)) else {
            return Vec::new();
        };

        let q_norm = l2_norm(query);
        let sig = lsh_signature(query);
        let mut probed: BTreeSet<usize> = BTreeSet::new();
        if let Some(list) = bucket.lsh_buckets.get(&sig) {
            probed.extend(list.iter().copied());
        }
        for bit in 0..LSH_BITS {
            let neighbor = sig ^ (1u8 << bit);
            if let Some(list) = bucket.lsh_buckets.get(&neighbor) {
                probed.extend(list.iter().copied());
            }
        }

        let mut scored =
            score_candidates(&bucket.entries, &probed, query, q_norm, metric, &is_visible);

        // Recall safeguard: if LSH probing yielded fewer than 4*k visible matches, scan exactly.
        if scored.len() < k.saturating_mul(4) && probed.len() < bucket.entries.len() {
            scored.clear();
            for entry in &bucket.entries {
                if entry.vec.len() != query.len() || !is_visible(entry.aid) {
                    continue;
                }
                let s = compute_score(entry, query, q_norm, metric);
                scored.push((entry.aid, entry.entity, s));
            }
        }

        match metric {
            DistanceMetric::Cosine => {
                scored.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
            }
            DistanceMetric::Euclidean => {
                scored.sort_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
            }
        }
        scored.truncate(k);
        scored
    }
}

fn score_candidates<F>(
    entries: &[VectorEntry],
    indices: &BTreeSet<usize>,
    query: &[f32],
    q_norm: f32,
    metric: DistanceMetric,
    is_visible: &F,
) -> Vec<(AssertionId, Option<Identity>, f32)>
where
    F: Fn(AssertionId) -> bool,
{
    let mut out = Vec::new();
    for &idx in indices {
        let entry = &entries[idx];
        if entry.vec.len() != query.len() || !is_visible(entry.aid) {
            continue;
        }
        out.push((
            entry.aid,
            entry.entity,
            compute_score(entry, query, q_norm, metric),
        ));
    }
    out
}

fn compute_score(entry: &VectorEntry, query: &[f32], q_norm: f32, metric: DistanceMetric) -> f32 {
    match metric {
        DistanceMetric::Cosine => {
            if entry.norm == 0.0 || q_norm == 0.0 || !entry.norm.is_finite() || !q_norm.is_finite()
            {
                return -1.0;
            }
            let dot: f64 = entry
                .vec
                .iter()
                .zip(query)
                .map(|(&a, &b)| f64::from(a) * f64::from(b))
                .sum();
            let norm_a: f64 = entry
                .vec
                .iter()
                .map(|&a| f64::from(a) * f64::from(a))
                .sum::<f64>()
                .sqrt();
            let norm_b: f64 = query
                .iter()
                .map(|&b| f64::from(b) * f64::from(b))
                .sum::<f64>()
                .sqrt();
            if norm_a == 0.0 || norm_b == 0.0 || !norm_a.is_finite() || !norm_b.is_finite() {
                return -1.0;
            }
            let score = dot / (norm_a * norm_b);
            if score.is_finite() {
                score as f32
            } else {
                -1.0
            }
        }
        DistanceMetric::Euclidean => {
            let d = entry
                .vec
                .iter()
                .zip(query)
                .map(|(&a, &b)| {
                    let diff = f64::from(a) - f64::from(b);
                    diff * diff
                })
                .sum::<f64>()
                .sqrt();
            if d.is_finite() {
                d as f32
            } else {
                f32::INFINITY
            }
        }
    }
}

#[inline]
fn l2_norm(v: &[f32]) -> f32 {
    let n = v
        .iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        .sqrt();
    if n.is_finite() {
        n as f32
    } else {
        f32::INFINITY
    }
}

/// Deterministic 8-bit random-hyperplane LSH signature using a pure-Rust hash sign matrix.
fn lsh_signature(v: &[f32]) -> u8 {
    let mut sig = 0u8;
    for bit in 0..LSH_BITS {
        let mut dot = 0.0f32;
        for (dim, &val) in v.iter().enumerate() {
            let h = splitmix_hash(((bit as u64) << 32) ^ (dim as u64));
            let sign = if (h & 1) == 0 { 1.0f32 } else { -1.0f32 };
            dot += val * sign;
        }
        if dot >= 0.0 {
            sig |= 1u8 << bit;
        }
    }
    sig
}

#[inline]
fn splitmix_hash(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
