//! Transactions as Ephemeral Frames executing lock-free against an O(1) snapshot
//! until coalesced commit via [`GroupCommitter`].

use std::collections::BTreeMap;
use std::sync::Arc;

use axiom_core::{
    Assertion, AssertionOp, Atom, AxiomError, DocumentProjection, FrameId, Identity, KindId, RoleId,
};
use axiom_engine::{EngineError, FrameTxSnapshot, TxCommitReceipt, TxWaveItem};
use axiom_storage::Vfs;

use crate::ebr::EpochGuard;
use crate::group_commit::GroupCommitter;

/// Ephemeral-frame transaction supporting lock-free staging, read-your-own-writes
/// document projections, zero-I/O abort, and coalesced Hybrid Causal Concurrency commit.
pub struct Transaction<V: Vfs + Send + Sync + 'static> {
    snapshot: FrameTxSnapshot,
    actor: Identity,
    staged: Vec<Assertion>,
    committer: Arc<GroupCommitter<V>>,
    _guard: EpochGuard,
}

impl<V: Vfs + Send + Sync + 'static> Transaction<V> {
    pub(crate) fn new(
        snapshot: FrameTxSnapshot,
        actor: Identity,
        committer: Arc<GroupCommitter<V>>,
        guard: EpochGuard,
    ) -> Self {
        Self {
            snapshot,
            actor,
            staged: Vec::new(),
            committer,
            _guard: guard,
        }
    }

    pub const fn parent_frame(&self) -> FrameId {
        self.snapshot.parent_frame
    }

    pub fn staged_len(&self) -> usize {
        self.staged.len()
    }

    /// Generates the next monotonic HLC timestamp relative to this transaction's clock.
    pub fn next_timestamp(&mut self, wall_ms: u64) -> axiom_core::HlcTimestamp {
        self.snapshot.clock_snapshot.tick(wall_ms)
    }

    /// Stages an immutable [`Assertion`] locally inside this ephemeral Frame (zero lock, zero I/O).
    pub fn stage(&mut self, assertion: Assertion) -> Result<(), EngineError> {
        assertion.validate_local()?;
        if self.staged.iter().any(|a| a.aid == assertion.aid) {
            return Err(EngineError::Core(AxiomError::DuplicateAssertion(
                assertion.aid,
            )));
        }
        self.snapshot
            .clock_snapshot
            .observe(assertion.t_assert, assertion.t_assert.physical_ms);
        self.staged.push(assertion);
        Ok(())
    }

    /// Read-your-own-writes document projection combining `base_projection` (from the
    /// committed parent frame) with this transaction's uncommitted staged assertions.
    pub fn project_document(
        &self,
        base_projection: &DocumentProjection,
        entity: Identity,
    ) -> DocumentProjection {
        self.project_document_with_lookup(base_projection, entity, |_| None)
    }

    /// Exact read-your-own-writes document projection using `lookup` to preserve fields
    /// from non-superseded base assertions when a staged assertion partially supersedes
    /// the entity's base state.
    pub fn project_document_with_lookup<F>(
        &self,
        base_projection: &DocumentProjection,
        entity: Identity,
        lookup: F,
    ) -> DocumentProjection
    where
        F: Fn(axiom_core::AssertionId) -> Option<Assertion>,
    {
        let superseded_by_staged: std::collections::BTreeSet<_> = self
            .staged
            .iter()
            .flat_map(|s| s.supersedes.iter().copied())
            .collect();

        let active_base: Vec<axiom_core::AssertionId> = base_projection
            .active_assertions
            .iter()
            .copied()
            .filter(|id| !superseded_by_staged.contains(id))
            .collect();

        let subject_role = self.snapshot.subject_role;
        let has_override = base_projection
            .active_assertions
            .iter()
            .any(|id| superseded_by_staged.contains(id));

        let mut fields: BTreeMap<(KindId, RoleId), Vec<Atom>> = if has_override {
            let mut rebuilt: BTreeMap<(KindId, RoleId), Vec<Atom>> = BTreeMap::new();
            let mut missing_base = false;
            for &aid in &active_base {
                let Some(a) = lookup(aid) else {
                    missing_base = true;
                    break;
                };
                if a.op != AssertionOp::Assert || !a.references_identity(entity) {
                    continue;
                }
                for (role, atom) in &a.bindings {
                    if *role == subject_role && atom.as_ref_id() == Some(entity) {
                        continue;
                    }
                    rebuilt
                        .entry((a.kind, *role))
                        .or_default()
                        .push(atom.clone());
                }
            }
            if missing_base {
                // Without full base assertion lookup, preserve existing base fields rather than
                // silently wiping untouched fields.
                base_projection.fields.clone()
            } else {
                rebuilt
            }
        } else {
            base_projection.fields.clone()
        };

        let mut active_assertions = active_base;
        for assertion in &self.staged {
            if assertion.op != AssertionOp::Assert
                || superseded_by_staged.contains(&assertion.aid)
                || !assertion.references_identity(entity)
            {
                continue;
            }
            if let Some(t) = self.snapshot.valid_at
                && !assertion.t_valid.contains(t)
            {
                continue;
            }
            active_assertions.push(assertion.aid);
            for (role, atom) in &assertion.bindings {
                if *role == subject_role && atom.as_ref_id() == Some(entity) {
                    continue;
                }
                fields
                    .entry((assertion.kind, *role))
                    .or_default()
                    .push(atom.clone());
            }
        }

        DocumentProjection {
            entity,
            frame: self.snapshot.parent_frame,
            fields,
            active_assertions,
        }
    }

    /// Aborts this ephemeral Frame in O(1) with zero WAL writes and zero lock acquisition.
    pub fn abort(self) {
        drop(self);
    }

    /// Submits this ephemeral Frame to the leader-follower [`GroupCommitter`] for
    /// Hybrid Causal Concurrency validation and coalesced WAL persistence.
    pub fn commit(self) -> Result<TxCommitReceipt, EngineError> {
        let item = TxWaveItem {
            parent_frame: self.snapshot.parent_frame,
            actor: self.actor,
            staged: self.staged,
        };
        let committer = self.committer;
        drop(self._guard);
        committer.submit(item)
    }
}
