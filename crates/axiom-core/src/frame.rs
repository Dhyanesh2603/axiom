use std::collections::{BTreeMap, BTreeSet};

use crate::id::{AssertionId, FrameId, KindId, PolicyId};

/// A causal cut represented by the minimal set of tip `AssertionId`s.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CausalFrontier(BTreeSet<AssertionId>);

impl CausalFrontier {
    pub fn empty() -> Self {
        Self(BTreeSet::new())
    }

    pub fn from_tips(tips: impl IntoIterator<Item = AssertionId>) -> Self {
        Self(tips.into_iter().collect())
    }

    pub fn tips(&self) -> &BTreeSet<AssertionId> {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &AssertionId> {
        self.0.iter()
    }
}

/// Deterministic algebraic merge operators for `ResolutionPolicy::Lattice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LatticeOp {
    /// Picks the maximum integer value on the conflicting role.
    MaxInt,
    /// Picks the minimum integer value on the conflicting role.
    MinInt,
    /// Sums conflicting integer values on the conflicting role (saturating).
    SumInt,
    /// Keeps all distinct values active (epistemic set-union without destructive overwrite).
    UnionAtoms,
}

/// How competing concurrent assertions occupying the same logical slot are resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ResolutionPolicy {
    /// Reject conflicts and return exact conflicting `(target, source)` assertion pairs.
    #[default]
    Strict,
    /// Pick highest `(t_assert, aid)` and emit a resolution assertion superseding losers.
    LastWriteWins,
    /// Keep all competing assertions active (multi-value epistemic truth).
    Coexist,
    /// Deterministically merge conflicting values via the specified lattice operator.
    Lattice(LatticeOp),
}

/// Per-policy default and per-`KindId` conflict-resolution overrides.
#[derive(Debug, Clone)]
pub struct PolicyTable {
    policies: BTreeMap<PolicyId, (ResolutionPolicy, BTreeMap<KindId, ResolutionPolicy>)>,
}

impl Default for PolicyTable {
    fn default() -> Self {
        let mut table = Self {
            policies: BTreeMap::new(),
        };
        table.define(
            PolicyId::from_label("policy:default"),
            ResolutionPolicy::Strict,
        );
        table
    }
}

impl PolicyTable {
    pub fn define(&mut self, policy_id: PolicyId, default_policy: ResolutionPolicy) {
        self.policies
            .entry(policy_id)
            .and_modify(|(def, _)| *def = default_policy)
            .or_insert_with(|| (default_policy, BTreeMap::new()));
    }

    pub fn set_kind_override(
        &mut self,
        policy_id: PolicyId,
        kind: KindId,
        resolution: ResolutionPolicy,
    ) {
        self.policies
            .entry(policy_id)
            .or_insert_with(|| (ResolutionPolicy::Strict, BTreeMap::new()))
            .1
            .insert(kind, resolution);
    }

    pub fn resolve(&self, policy_id: PolicyId, kind: KindId) -> ResolutionPolicy {
        let Some((default_policy, overrides)) = self.policies.get(&policy_id) else {
            return ResolutionPolicy::Strict;
        };
        overrides.get(&kind).copied().unwrap_or(*default_policy)
    }
}

/// First-class, lightweight, composable reality boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub fid: FrameId,
    pub base: Option<FrameId>,
    pub cut: CausalFrontier,
    pub overlay: BTreeSet<AssertionId>,
    pub valid_at: Option<i64>,
    pub policy: PolicyId,
    pub read_only: bool,
}
