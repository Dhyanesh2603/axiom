//! Frame-aware Metric/Vector Approximate Nearest-Neighbor (ANN) index
//! backed by a deterministic, pure-Rust multi-layer **HNSW** graph (Malkov & Yashunin 2018)
//! with exact-scan fallback when heavy Frame filtering reduces visible candidates below `k`.

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};

use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, Literal, RoleId};

/// Default HNSW out-degree per upper layer (`M`).
pub const HNSW_M: usize = 16;
/// Maximum out-degree at base layer 0 (`M_max0 = 2 * M`).
pub const HNSW_M_MAX0: usize = 32;
/// Beam width during HNSW index construction.
pub const HNSW_EF_CONSTRUCTION: usize = 96;
/// Default beam width during HNSW search.
pub const HNSW_EF_SEARCH: usize = 128;
const HNSW_MAX_LEVEL: usize = 12;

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

#[derive(Debug, Clone, Copy)]
struct OrdDist {
    dist: f64,
    idx: usize,
}

impl PartialEq for OrdDist {
    fn eq(&self, other: &Self) -> bool {
        self.dist.total_cmp(&other.dist) == Ordering::Equal && self.idx == other.idx
    }
}

impl Eq for OrdDist {}

impl PartialOrd for OrdDist {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrdDist {
    fn cmp(&self, other: &Self) -> Ordering {
        self.dist
            .total_cmp(&other.dist)
            .then_with(|| self.idx.cmp(&other.idx))
    }
}

/// Deterministic multi-layer HNSW graph for a fixed `(KindId, RoleId, dim)`.
///
/// Upper layers maintain greedy skip-list hubs (`M = 16`); layer `0` keeps up to `M_max0 = 32`
/// bidirectional links pruned with the diversity heuristic from Algorithm 4 of Malkov & Yashunin.
#[derive(Debug, Clone, Default)]
struct HnswGraph {
    entries: Vec<VectorEntry>,
    /// Pre-normalized unit vectors for branchless, sqrt-free cosine distance routing.
    unit_vecs: Vec<Vec<f32>>,
    /// `true` when the corresponding entry has a finite non-zero L2 norm.
    unit_valid: Vec<bool>,
    /// Per-node adjacency lists indexed by `[node_idx][layer]`.
    links: Vec<Vec<Vec<usize>>>,
    entry_point: Option<usize>,
    max_level: usize,
}

impl PartialEq for HnswGraph {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
            && self.links == other.links
            && self.entry_point == other.entry_point
            && self.max_level == other.max_level
    }
}

impl Eq for HnswGraph {}

impl HnswGraph {
    fn insert(&mut self, entry: VectorEntry) {
        let new_idx = self.entries.len();
        let level = sample_level(entry.aid);
        let (unit, valid) = normalize_vec(&entry.vec);
        self.entries.push(entry);
        self.unit_vecs.push(unit);
        self.unit_valid.push(valid);
        self.links.push(vec![Vec::new(); level + 1]);

        let Some(mut cur_ep) = self.entry_point else {
            self.entry_point = Some(new_idx);
            self.max_level = level;
            return;
        };

        let q_valid = self.unit_valid[new_idx];
        let mut cur_dist = self.pair_dist(new_idx, cur_ep);

        // 1. Greedy descent across layers strictly above `level`.
        if self.max_level > level {
            for layer in (level + 1..=self.max_level).rev() {
                let (next_ep, next_dist) = self.greedy_search_layer_unit(
                    &self.unit_vecs[new_idx],
                    q_valid,
                    cur_ep,
                    cur_dist,
                    layer,
                );
                cur_ep = next_ep;
                cur_dist = next_dist;
            }
        }

        // 2. Beam search and bidirectional heuristic neighbor wiring down to layer 0.
        let top = level.min(self.max_level);
        for layer in (0..=top).rev() {
            let candidates = self.search_layer_raw(
                &self.unit_vecs[new_idx],
                q_valid,
                cur_ep,
                HNSW_EF_CONSTRUCTION,
                layer,
            );
            if let Some(best) = candidates.first() {
                cur_ep = best.idx;
            }
            let max_conn = if layer == 0 { HNSW_M_MAX0 } else { HNSW_M };
            let selected = self.select_neighbors_heuristic(&candidates, max_conn);
            self.links[new_idx][layer] = selected.clone();

            for nb in selected {
                if !self.links[nb][layer].contains(&new_idx) {
                    self.links[nb][layer].push(new_idx);
                }
                if self.links[nb][layer].len() > max_conn {
                    let mut nb_cands: Vec<OrdDist> = self.links[nb][layer]
                        .iter()
                        .map(|&other| OrdDist {
                            dist: self.pair_dist(nb, other),
                            idx: other,
                        })
                        .collect();
                    nb_cands.sort();
                    let pruned = self.select_neighbors_heuristic(&nb_cands, max_conn);
                    self.links[nb][layer] = pruned;
                }
            }
        }

        if level > self.max_level {
            self.max_level = level;
            self.entry_point = Some(new_idx);
        }
    }

    #[inline]
    fn pair_dist(&self, a: usize, b: usize) -> f64 {
        if !self.unit_valid[a] || !self.unit_valid[b] {
            return 2.0;
        }
        unit_cosine_dist(&self.unit_vecs[a], &self.unit_vecs[b])
    }

    #[inline]
    fn query_dist(&self, q_unit: &[f32], q_valid: bool, idx: usize) -> f64 {
        if !q_valid || !self.unit_valid[idx] {
            return 2.0;
        }
        unit_cosine_dist(q_unit, &self.unit_vecs[idx])
    }

    fn greedy_search_layer_unit(
        &self,
        q_unit: &[f32],
        q_valid: bool,
        mut cur: usize,
        mut cur_dist: f64,
        layer: usize,
    ) -> (usize, f64) {
        loop {
            let mut changed = false;
            if let Some(nbs) = self.links[cur].get(layer) {
                for &nb in nbs {
                    let d = self.query_dist(q_unit, q_valid, nb);
                    if d < cur_dist || (d == cur_dist && nb < cur) {
                        cur = nb;
                        cur_dist = d;
                        changed = true;
                    }
                }
            }
            if !changed {
                return (cur, cur_dist);
            }
        }
    }

    fn search_layer_raw(
        &self,
        q_unit: &[f32],
        q_valid: bool,
        entry: usize,
        ef: usize,
        layer: usize,
    ) -> Vec<OrdDist> {
        let ef = ef.max(1);
        let mut visited = vec![false; self.entries.len()];
        visited[entry] = true;
        let ep_dist = self.query_dist(q_unit, q_valid, entry);
        let start = OrdDist {
            dist: ep_dist,
            idx: entry,
        };
        let mut candidates: BinaryHeap<Reverse<OrdDist>> = BinaryHeap::new();
        let mut results: BinaryHeap<OrdDist> = BinaryHeap::new();
        candidates.push(Reverse(start));
        results.push(start);

        while let Some(Reverse(curr)) = candidates.pop() {
            if let Some(worst) = results.peek()
                && curr.dist > worst.dist
                && results.len() >= ef
            {
                break;
            }
            let Some(nbs) = self.links[curr.idx].get(layer) else {
                continue;
            };
            for &nb in nbs {
                if visited[nb] {
                    continue;
                }
                visited[nb] = true;
                let dist = self.query_dist(q_unit, q_valid, nb);
                let should_add =
                    results.len() < ef || results.peek().is_some_and(|w| dist < w.dist);
                if should_add {
                    let item = OrdDist { dist, idx: nb };
                    candidates.push(Reverse(item));
                    results.push(item);
                    if results.len() > ef {
                        results.pop();
                    }
                }
            }
        }

        let mut out = results.into_vec();
        out.sort();
        out
    }

    /// Algorithm 4 diversity heuristic: prefer neighbors closer to the query than to
    /// already-selected neighbors so the graph spans diverse angular directions.
    fn select_neighbors_heuristic(&self, sorted_cands: &[OrdDist], max_conn: usize) -> Vec<usize> {
        let mut selected: Vec<usize> = Vec::with_capacity(max_conn.min(sorted_cands.len()));
        let mut discarded: Vec<usize> = Vec::new();
        for cand in sorted_cands {
            if selected.len() >= max_conn {
                break;
            }
            let keep = selected
                .iter()
                .all(|&sel| self.pair_dist(cand.idx, sel) >= cand.dist);
            if keep {
                selected.push(cand.idx);
            } else {
                discarded.push(cand.idx);
            }
        }
        // Fill remaining slots with closest discarded candidates to guarantee connectivity.
        for idx in discarded {
            if selected.len() >= max_conn {
                break;
            }
            selected.push(idx);
        }
        selected
    }

    fn search_cosine_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        ef_search: usize,
        is_visible: &F,
    ) -> Vec<(AssertionId, Option<Identity>, f32)>
    where
        F: Fn(AssertionId) -> bool,
    {
        let Some(mut cur_ep) = self.entry_point else {
            return Vec::new();
        };
        let q_norm = l2_norm_f64(query);
        let (q_unit, q_valid) = normalize_vec(query);
        let mut cur_dist = self.query_dist(&q_unit, q_valid, cur_ep);

        for layer in (1..=self.max_level).rev() {
            let (next_ep, next_dist) =
                self.greedy_search_layer_unit(&q_unit, q_valid, cur_ep, cur_dist, layer);
            cur_ep = next_ep;
            cur_dist = next_dist;
        }

        // Walk invisible (superseded / other-branch) nodes to preserve graph reachability,
        // collecting only visible entries into the top-`k` result list.
        let ef = ef_search.max(k.saturating_mul(2)).max(1);
        let mut visited = vec![false; self.entries.len()];
        visited[cur_ep] = true;
        let start = OrdDist {
            dist: cur_dist,
            idx: cur_ep,
        };
        let mut candidates: BinaryHeap<Reverse<OrdDist>> = BinaryHeap::new();
        let mut explored: BinaryHeap<OrdDist> = BinaryHeap::new();
        let mut visible_results: BinaryHeap<OrdDist> = BinaryHeap::new();
        candidates.push(Reverse(start));
        explored.push(start);
        if is_visible(self.entries[cur_ep].aid) {
            visible_results.push(start);
        }

        while let Some(Reverse(curr)) = candidates.pop() {
            if let Some(worst_vis) = visible_results.peek()
                && visible_results.len() >= k
                && explored.len() >= ef
                && curr.dist > worst_vis.dist
                && explored.peek().is_some_and(|w| curr.dist > w.dist)
            {
                break;
            }
            let Some(nbs) = self.links[curr.idx].first() else {
                continue;
            };
            for &nb in nbs {
                if visited[nb] {
                    continue;
                }
                visited[nb] = true;
                let dist = self.query_dist(&q_unit, q_valid, nb);
                let item = OrdDist { dist, idx: nb };
                let keep_for_walk =
                    explored.len() < ef || explored.peek().is_some_and(|w| dist < w.dist);
                if keep_for_walk {
                    candidates.push(Reverse(item));
                    explored.push(item);
                    if explored.len() > ef {
                        explored.pop();
                    }
                }
                if is_visible(self.entries[nb].aid) {
                    let take = visible_results.len() < k
                        || visible_results.peek().is_some_and(|w| dist < w.dist);
                    if take {
                        visible_results.push(item);
                        if visible_results.len() > k {
                            visible_results.pop();
                        }
                    }
                }
            }
        }

        // Exact fallback when heavy Frame/branch filtering yields fewer than `k` visible nodes.
        let mut out: Vec<(AssertionId, Option<Identity>, f32)> = if visible_results.len() < k {
            self.entries
                .iter()
                .filter(|e| is_visible(e.aid))
                .map(|e| {
                    (
                        e.aid,
                        e.entity,
                        compute_score(e, query, q_norm as f32, DistanceMetric::Cosine),
                    )
                })
                .collect()
        } else {
            visible_results
                .into_vec()
                .into_iter()
                .map(|o| {
                    let e = &self.entries[o.idx];
                    (
                        e.aid,
                        e.entity,
                        compute_score(e, query, q_norm as f32, DistanceMetric::Cosine),
                    )
                })
                .collect()
        };

        out.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        out.truncate(k);
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RoleVectorBucket {
    /// Partitioned by vector dimension so HNSW nodes inside each graph always share `dim`.
    by_dim: BTreeMap<usize, HnswGraph>,
}

/// Per-`(KindId, RoleId)` vector index supporting Frame-filtered HNSW ANN & exact queries.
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

    /// Indexes every `VecF32` literal bound in `assertion` into its `(KindId, RoleId, dim)` HNSW graph.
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
            let dim = vec.len();
            let norm = l2_norm(&vec);
            let bucket = self.buckets.entry((assertion.kind, role)).or_default();
            let graph = bucket.by_dim.entry(dim).or_default();
            graph.insert(VectorEntry {
                aid: assertion.aid,
                entity,
                vec,
                norm,
            });
            self.total_vectors += 1;
        }
    }

    /// Returns up to `k` visible nearest-neighbor `(AssertionId, Option<Identity>, score)` matches
    /// for `(kind, role)`. Uses multi-layer HNSW for [`DistanceMetric::Cosine`] (with exact-scan
    /// fallback under heavy Frame filtering) and exact `f64`-precision scan for [`DistanceMetric::Euclidean`].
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
        let Some(graph) = bucket.by_dim.get(&query.len()) else {
            return Vec::new();
        };
        match metric {
            DistanceMetric::Cosine => {
                graph.search_cosine_filtered(query, k, HNSW_EF_SEARCH, &is_visible)
            }
            DistanceMetric::Euclidean => {
                let q_norm = l2_norm(query);
                let mut scored: Vec<(AssertionId, Option<Identity>, f32)> = graph
                    .entries
                    .iter()
                    .filter(|e| is_visible(e.aid))
                    .map(|e| (e.aid, e.entity, compute_score(e, query, q_norm, metric)))
                    .collect();
                scored.sort_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
                scored.truncate(k);
                scored
            }
        }
    }

    /// Searches across every `(KindId, RoleId)` bucket containing embeddings of dimension `query.len()`.
    pub fn search_all_filtered<F>(
        &self,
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
        let mut combined = Vec::new();
        for (&(kind, role), bucket) in &self.buckets {
            if bucket.by_dim.contains_key(&query.len()) {
                combined.extend(self.search_filtered(kind, role, query, k, metric, &is_visible));
            }
        }
        match metric {
            DistanceMetric::Cosine => {
                combined.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
            }
            DistanceMetric::Euclidean => {
                combined.sort_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
            }
        }
        combined.truncate(k);
        combined
    }

    /// Returns the number of HNSW levels currently in the `(kind, role, dim)` graph (for diagnostics/benchmarks).
    pub fn max_level(&self, kind: KindId, role: RoleId, dim: usize) -> Option<usize> {
        self.buckets
            .get(&(kind, role))
            .and_then(|b| b.by_dim.get(&dim))
            .map(|g| g.max_level)
    }
}

fn sample_level(aid: AssertionId) -> usize {
    let bytes = aid.as_identity().to_le_bytes();
    let mut seed = [0u8; 8];
    seed.copy_from_slice(&bytes[..8]);
    let h = splitmix_hash(u64::from_le_bytes(seed));
    let u = ((h >> 11) as f64 + 0.5) / ((1u64 << 53) as f64);
    let ml = 1.0 / (HNSW_M as f64).ln();
    ((-u.ln() * ml).floor() as usize).min(HNSW_MAX_LEVEL)
}

fn normalize_vec(v: &[f32]) -> (Vec<f32>, bool) {
    let n = l2_norm_f64(v);
    if n == 0.0 || !n.is_finite() {
        return (vec![0.0; v.len()], false);
    }
    let inv = 1.0 / n;
    (
        v.iter().map(|&x| (f64::from(x) * inv) as f32).collect(),
        true,
    )
}

#[inline]
fn unit_cosine_dist(a: &[f32], b: &[f32]) -> f64 {
    let dot: f32 = a.iter().zip(b).map(|(&x, &y)| x * y).sum();
    let sim = f64::from(dot).clamp(-1.0, 1.0);
    if sim.is_finite() { 1.0 - sim } else { 2.0 }
}

#[inline]
fn l2_norm_f64(v: &[f32]) -> f64 {
    v.iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        .sqrt()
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
            let norm_a = l2_norm_f64(&entry.vec);
            let norm_b = l2_norm_f64(query);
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
    let n = l2_norm_f64(v);
    if n.is_finite() {
        n as f32
    } else {
        f32::INFINITY
    }
}

#[inline]
fn splitmix_hash(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
