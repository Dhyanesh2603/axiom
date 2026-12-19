use std::collections::{BTreeMap, BTreeSet};

use crate::assertion::Assertion;
use crate::error::SlotConflict;
use crate::id::{AssertionId, FrameId, Identity, KindId, PolicyId};
use crate::time::ValidInterval;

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

/// First-class workload center of gravity defining Axiom's default conflict-resolution
/// policy and buffer pool tuning without sacrificing per-`KindId` overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WorkloadProfile {
    /// Balanced general-purpose fabric: fail-closed `Strict` default with explicit per-Kind overrides.
    #[default]
    HybridDefault,
    /// Multi-author documents, graphs & CRDT sequences: keep concurrent facts (`Coexist`).
    Collaborative,
    /// Financial/audit ledgers & invariants: reject all concurrent slot conflicts (`Strict`).
    StrictLedger,
    /// High-fanout bitemporal analytics & differential views: LWW default + larger buffer pool.
    TemporalAnalytics,
}

impl WorkloadProfile {
    pub const fn default_resolution_policy(self) -> ResolutionPolicy {
        match self {
            Self::HybridDefault | Self::StrictLedger => ResolutionPolicy::Strict,
            Self::Collaborative => ResolutionPolicy::Coexist,
            Self::TemporalAnalytics => ResolutionPolicy::LastWriteWins,
        }
    }

    pub const fn recommended_cache_bytes(self) -> usize {
        match self {
            Self::TemporalAnalytics => 64 * 1024 * 1024,
            Self::StrictLedger => 16 * 1024 * 1024,
            Self::HybridDefault | Self::Collaborative => 32 * 1024 * 1024,
        }
    }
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

/// Epistemic / provenance / kind / temporal visibility filter evaluated over projections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VisibilityScope {
    pub allowed_provenance: Option<BTreeSet<Identity>>,
    pub denied_provenance: BTreeSet<Identity>,
    pub allowed_kinds: Option<BTreeSet<KindId>>,
    pub denied_kinds: BTreeSet<KindId>,
    pub valid_window: Option<ValidInterval>,
    pub exclude_meta: bool,
}

impl VisibilityScope {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow_provenance(mut self, actor: Identity) -> Self {
        self.allowed_provenance
            .get_or_insert_with(BTreeSet::new)
            .insert(actor);
        self
    }

    pub fn deny_provenance(mut self, actor: Identity) -> Self {
        self.denied_provenance.insert(actor);
        self
    }

    pub fn allow_kind(mut self, kind: KindId) -> Self {
        self.allowed_kinds
            .get_or_insert_with(BTreeSet::new)
            .insert(kind);
        self
    }

    pub fn deny_kind(mut self, kind: KindId) -> Self {
        self.denied_kinds.insert(kind);
        self
    }

    pub fn with_valid_window(mut self, window: ValidInterval) -> Self {
        self.valid_window = Some(window);
        self
    }

    pub fn excluding_meta(mut self) -> Self {
        self.exclude_meta = true;
        self
    }

    /// Returns `true` if `assertion` satisfies all scope constraints.
    pub fn matches(&self, assertion: &Assertion) -> bool {
        if self.exclude_meta && crate::meta::is_meta_kind(assertion.kind) {
            return false;
        }
        if self.denied_provenance.contains(&assertion.provenance) {
            return false;
        }
        if let Some(allowed) = &self.allowed_provenance
            && !allowed.contains(&assertion.provenance)
        {
            return false;
        }
        if self.denied_kinds.contains(&assertion.kind) {
            return false;
        }
        if let Some(allowed) = &self.allowed_kinds
            && !allowed.contains(&assertion.kind)
        {
            return false;
        }
        if let Some(window) = self.valid_window
            && !window.overlaps(assertion.t_valid)
        {
            return false;
        }
        true
    }
}

/// Ordered stack of composable reality layers (`layers[0] ⊕ layers[1] ⊕ ... ⊕ layers[k]`),
/// where higher layers override lower layers on matching keyed `SlotKey`s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameStack {
    layers: Vec<FrameId>,
}

impl FrameStack {
    pub fn new(base: FrameId) -> Self {
        Self { layers: vec![base] }
    }

    pub fn push(mut self, layer: FrameId) -> Self {
        self.layers.push(layer);
        self
    }

    pub fn layers(&self) -> &[FrameId] {
        &self.layers
    }

    pub fn top(&self) -> FrameId {
        *self.layers.last().expect("FrameStack is non-empty")
    }
}

/// Classification of how a conflicting logical slot would be handled during a merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedResolution {
    StrictConflict(SlotConflict),
    LastWriteWins {
        conflict: SlotConflict,
        winner: AssertionId,
    },
    Coexist(SlotConflict),
    Lattice {
        conflict: SlotConflict,
        op: LatticeOp,
    },
}

/// Read-only dry-run preview produced by inspecting a merge before mutating state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergePreview {
    pub target: FrameId,
    pub source: FrameId,
    pub would_import: Vec<AssertionId>,
    pub resolutions: Vec<PlannedResolution>,
    pub has_strict_conflicts: bool,
}

/// Summary returned after atomically rebasing a branch onto another frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseReport {
    pub branch: FrameId,
    pub onto: FrameId,
    pub rebased_frame: FrameId,
    pub replayed_count: usize,
    pub rewritten_map: BTreeMap<AssertionId, AssertionId>,
}

/// Summary returned after cherry-picking selected assertions into a target frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CherryPickReport {
    pub target: FrameId,
    pub picked_map: BTreeMap<AssertionId, AssertionId>,
}
