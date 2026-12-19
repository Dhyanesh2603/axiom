//! Bidirectional Causal DAG index separating `supersedes` and `causes`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use axiom_core::{Assertion, AssertionId, CausalFrontier, HlcTimestamp};

use crate::bitmap::{CausalBitmap, SeqId};

/// Bidirectional adjacency index over `supersedes` and `causes` DAGs plus dense `SeqId`s
/// and assertion timestamps.
///
/// Reverse adjacency (`superseded_by`, `caused_by`) enables:
/// - **O(reverse-degree)** frame-scoped supersession checks (`is_superseded_in`)
/// - Forward causal impact queries (`trace_effects`) without scanning the store
/// - Dense [`SeqId`] mapping powering copy-on-write [`CausalBitmap`] visibility checks
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CausalDagIndex {
    aid_to_seq: BTreeMap<AssertionId, SeqId>,
    seq_to_aid: Vec<AssertionId>,
    timestamps: BTreeMap<AssertionId, HlcTimestamp>,
    supersedes: BTreeMap<AssertionId, BTreeSet<AssertionId>>,
    superseded_by: BTreeMap<AssertionId, BTreeSet<AssertionId>>,
    causes: BTreeMap<AssertionId, BTreeSet<AssertionId>>,
    caused_by: BTreeMap<AssertionId, BTreeSet<AssertionId>>,
}

impl CausalDagIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts an assertion's dense `SeqId`, timestamp, and forward/reverse causal edges.
    pub fn insert(&mut self, assertion: &Assertion) {
        if !self.aid_to_seq.contains_key(&assertion.aid) {
            let seq = SeqId(u32::try_from(self.seq_to_aid.len()).expect("SeqId u32 overflow"));
            self.aid_to_seq.insert(assertion.aid, seq);
            self.seq_to_aid.push(assertion.aid);
        }
        self.timestamps.insert(assertion.aid, assertion.t_assert);

        if !assertion.supersedes.is_empty() {
            let entry = self.supersedes.entry(assertion.aid).or_default();
            for &target in &assertion.supersedes {
                entry.insert(target);
                self.superseded_by
                    .entry(target)
                    .or_default()
                    .insert(assertion.aid);
            }
        }

        if !assertion.causes.is_empty() {
            let entry = self.causes.entry(assertion.aid).or_default();
            for &parent in &assertion.causes {
                entry.insert(parent);
                self.caused_by
                    .entry(parent)
                    .or_default()
                    .insert(assertion.aid);
            }
        }
    }

    #[inline]
    pub fn contains(&self, aid: AssertionId) -> bool {
        self.timestamps.contains_key(&aid)
    }

    #[inline]
    pub fn seq_of(&self, aid: AssertionId) -> Option<SeqId> {
        self.aid_to_seq.get(&aid).copied()
    }

    #[inline]
    pub fn aid_of(&self, seq: SeqId) -> Option<AssertionId> {
        self.seq_to_aid.get(seq.0 as usize).copied()
    }

    /// Computes the full causal closure bitmap reachable backwards from `seeds`.
    pub fn closure_bitmap_from(
        &self,
        seeds: impl IntoIterator<Item = AssertionId>,
    ) -> CausalBitmap {
        let mut bitmap = CausalBitmap::new();
        let mut queue: VecDeque<AssertionId> = seeds.into_iter().collect();

        while let Some(aid) = queue.pop_front() {
            let Some(seq) = self.seq_of(aid) else {
                continue;
            };
            if !bitmap.insert(seq) {
                continue;
            }
            if let Some(sups) = self.supersedes.get(&aid) {
                for &p in sups {
                    if self.seq_of(p).is_some_and(|ps| !bitmap.contains(ps)) {
                        queue.push_back(p);
                    }
                }
            }
            if let Some(cs) = self.causes.get(&aid) {
                for &p in cs {
                    if self.seq_of(p).is_some_and(|ps| !bitmap.contains(ps)) {
                        queue.push_back(p);
                    }
                }
            }
        }
        bitmap
    }

    /// Computes the bitmap of assertions superseded by any member of `closure`.
    pub fn superseded_bitmap_for_closure(&self, closure: &CausalBitmap) -> CausalBitmap {
        let mut superseded = CausalBitmap::new();
        for seq in closure.iter() {
            let aid = self.seq_to_aid[seq.0 as usize];
            if let Some(targets) = self.supersedes.get(&aid) {
                for &target in targets {
                    if let Some(t_seq) = self.seq_of(target)
                        && closure.contains(t_seq)
                    {
                        superseded.insert(t_seq);
                    }
                }
            }
        }
        superseded
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.timestamps.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.timestamps.is_empty()
    }

    #[inline]
    pub fn timestamp_of(&self, aid: AssertionId) -> Option<HlcTimestamp> {
        self.timestamps.get(&aid).copied()
    }

    pub fn supersedes_of(&self, aid: AssertionId) -> Option<&BTreeSet<AssertionId>> {
        self.supersedes.get(&aid)
    }

    pub fn superseded_by(&self, aid: AssertionId) -> Option<&BTreeSet<AssertionId>> {
        self.superseded_by.get(&aid)
    }

    pub fn causes_of(&self, aid: AssertionId) -> Option<&BTreeSet<AssertionId>> {
        self.causes.get(&aid)
    }

    pub fn caused_by(&self, aid: AssertionId) -> Option<&BTreeSet<AssertionId>> {
        self.caused_by.get(&aid)
    }

    /// Returns `true` if `aid` is superseded by any assertion belonging to `closure`.
    /// Runs in **O(reverse-degree)** time.
    pub fn is_superseded_in(&self, aid: AssertionId, closure: &BTreeSet<AssertionId>) -> bool {
        self.superseded_by
            .get(&aid)
            .is_some_and(|supers| supers.iter().any(|s| closure.contains(s)))
    }

    /// Computes the full causal closure reachable backwards from `seeds` across both
    /// `supersedes` and `causes` edges.
    pub fn closure_from(
        &self,
        seeds: impl IntoIterator<Item = AssertionId>,
    ) -> BTreeSet<AssertionId> {
        let mut visited = BTreeSet::new();
        let mut queue: VecDeque<AssertionId> = seeds.into_iter().collect();

        while let Some(aid) = queue.pop_front() {
            if !self.timestamps.contains_key(&aid) || !visited.insert(aid) {
                continue;
            }
            if let Some(sups) = self.supersedes.get(&aid) {
                for &p in sups {
                    if !visited.contains(&p) {
                        queue.push_back(p);
                    }
                }
            }
            if let Some(cs) = self.causes.get(&aid) {
                for &p in cs {
                    if !visited.contains(&p) {
                        queue.push_back(p);
                    }
                }
            }
        }
        visited
    }

    /// Computes the minimal frontier tip set of `closure` (assertions with no child
    /// inside `closure` along either `supersedes` or `causes`).
    pub fn frontier_of(&self, closure: &BTreeSet<AssertionId>) -> CausalFrontier {
        let tips = closure.iter().copied().filter(|&aid| {
            let has_sup_child = self
                .superseded_by
                .get(&aid)
                .is_some_and(|children| children.iter().any(|c| closure.contains(c)));
            let has_cause_child = self
                .caused_by
                .get(&aid)
                .is_some_and(|children| children.iter().any(|c| closure.contains(c)));
            !has_sup_child && !has_cause_child
        });
        CausalFrontier::from_tips(tips)
    }

    /// Walks backwards strictly along `causes` edges (lineage query), bounded to `closure`.
    pub fn trace_causes(
        &self,
        start: AssertionId,
        closure: &BTreeSet<AssertionId>,
    ) -> Vec<AssertionId> {
        if !closure.contains(&start) || !self.timestamps.contains_key(&start) {
            return Vec::new();
        }
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::from([start]);
        let mut result = Vec::new();

        while let Some(aid) = queue.pop_front() {
            if !visited.insert(aid) {
                continue;
            }
            result.push(aid);
            if let Some(parents) = self.causes.get(&aid) {
                for &p in parents {
                    if closure.contains(&p) && !visited.contains(&p) {
                        queue.push_back(p);
                    }
                }
            }
        }
        result
    }

    /// Walks forwards strictly along `caused_by` edges (impact analysis), bounded to `closure`.
    pub fn trace_effects(
        &self,
        start: AssertionId,
        closure: &BTreeSet<AssertionId>,
    ) -> Vec<AssertionId> {
        if !closure.contains(&start) || !self.timestamps.contains_key(&start) {
            return Vec::new();
        }
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::from([start]);
        let mut result = Vec::new();

        while let Some(aid) = queue.pop_front() {
            if !visited.insert(aid) {
                continue;
            }
            result.push(aid);
            if let Some(children) = self.caused_by.get(&aid) {
                for &c in children {
                    if closure.contains(&c) && !visited.contains(&c) {
                        queue.push_back(c);
                    }
                }
            }
        }
        result
    }
}
