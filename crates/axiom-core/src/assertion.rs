use std::collections::{BTreeMap, BTreeSet};

use crate::atom::Atom;
use crate::error::AxiomError;
use crate::id::{AssertionId, Identity, KindId, RoleId};
use crate::time::{HlcTimestamp, ValidInterval};

/// Whether an `Assertion` establishes new state or retires prior assertion(s).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AssertionOp {
    Assert,
    Retract,
}

/// The sole unit of stored information in Axiom: an immutable, n-ary fact.
///
/// Separates `supersedes` (state replacement driving frontier materialization)
/// from `causes` (causal lineage driving provenance/impact queries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assertion {
    pub aid: AssertionId,
    pub kind: KindId,
    pub op: AssertionOp,
    pub bindings: BTreeMap<RoleId, Atom>,
    pub supersedes: BTreeSet<AssertionId>,
    pub causes: BTreeSet<AssertionId>,
    pub t_valid: ValidInterval,
    pub t_assert: HlcTimestamp,
    pub provenance: Identity,
}

impl Assertion {
    /// Starts constructing an `Assertion` using [`AssertionBuilder`].
    pub fn builder(
        aid: AssertionId,
        kind: KindId,
        op: AssertionOp,
        t_assert: HlcTimestamp,
        provenance: Identity,
    ) -> AssertionBuilder {
        AssertionBuilder {
            aid,
            kind,
            op,
            bindings: BTreeMap::new(),
            supersedes: BTreeSet::new(),
            causes: BTreeSet::new(),
            t_valid: None,
            t_assert,
            provenance,
        }
    }

    /// Returns `true` if `id` is referenced by any role binding in this assertion.
    pub fn references_identity(&self, id: Identity) -> bool {
        self.bindings
            .values()
            .any(|atom| atom.as_ref_id() == Some(id))
    }

    /// Performs assertion-local structural validation (independent of fabric state).
    pub fn validate_local(&self) -> Result<(), AxiomError> {
        if self.bindings.is_empty() {
            return Err(AxiomError::EmptyBindings);
        }
        if self.supersedes.contains(&self.aid) {
            return Err(AxiomError::CausalCycle {
                assertion: self.aid,
                target: self.aid,
            });
        }
        if self.causes.contains(&self.aid) {
            return Err(AxiomError::CausalCycle {
                assertion: self.aid,
                target: self.aid,
            });
        }
        if self.t_assert.physical_ms == u64::MAX && self.t_assert.logical == u32::MAX {
            return Err(AxiomError::ClockOverflow);
        }
        // ValidInterval already guarantees start < end at construction.
        Ok(())
    }
}

/// Ergonomic validated builder for [`Assertion`].
#[derive(Debug, Clone)]
pub struct AssertionBuilder {
    aid: AssertionId,
    kind: KindId,
    op: AssertionOp,
    bindings: BTreeMap<RoleId, Atom>,
    supersedes: BTreeSet<AssertionId>,
    causes: BTreeSet<AssertionId>,
    t_valid: Option<ValidInterval>,
    t_assert: HlcTimestamp,
    provenance: Identity,
}

impl AssertionBuilder {
    pub fn bind(mut self, role: RoleId, atom: Atom) -> Self {
        self.bindings.insert(role, atom);
        self
    }

    pub fn supersede(mut self, target: AssertionId) -> Self {
        self.supersedes.insert(target);
        self
    }

    pub fn supersedes(mut self, targets: impl IntoIterator<Item = AssertionId>) -> Self {
        self.supersedes.extend(targets);
        self
    }

    pub fn cause(mut self, parent: AssertionId) -> Self {
        self.causes.insert(parent);
        self
    }

    pub fn causes(mut self, parents: impl IntoIterator<Item = AssertionId>) -> Self {
        self.causes.extend(parents);
        self
    }

    pub fn valid_interval(mut self, interval: ValidInterval) -> Self {
        self.t_valid = Some(interval);
        self
    }

    /// Builds and validates the `Assertion`.
    ///
    /// Defaults `t_valid` to `[t_assert.physical_ms as i64, +inf)` when omitted.
    pub fn build(self) -> Result<Assertion, AxiomError> {
        let default_start = i64::try_from(self.t_assert.physical_ms)
            .unwrap_or(i64::MAX - 1)
            .min(i64::MAX - 1);
        let t_valid = match self.t_valid {
            Some(interval) => interval,
            None => ValidInterval::from(default_start)?,
        };
        let assertion = Assertion {
            aid: self.aid,
            kind: self.kind,
            op: self.op,
            bindings: self.bindings,
            supersedes: self.supersedes,
            causes: self.causes,
            t_valid,
            t_assert: self.t_assert,
            provenance: self.provenance,
        };
        assertion.validate_local()?;
        Ok(assertion)
    }
}
