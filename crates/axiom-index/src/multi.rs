//! Unified `MultiAxisIndex` coordinating all four v1 indexes and deterministic rebuild.

use std::collections::BTreeSet;

use axiom_core::{Assertion, AssertionId, SlotSchemaRegistry};
use axiom_storage::RecoveredStorage;

use crate::causal::CausalDagIndex;
use crate::identity::IdentityIndex;
use crate::incidence::IncidenceIndex;
use crate::slot::SlotKeyIndex;
use crate::vector::VectorIndex;

/// Unified index bundle with idempotent insertion and exact recovery rebuild.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MultiAxisIndex {
    pub identity: IdentityIndex,
    pub incidence: IncidenceIndex,
    pub causal: CausalDagIndex,
    pub slot: SlotKeyIndex,
    pub vector: VectorIndex,
    indexed_assertions: BTreeSet<AssertionId>,
    generation: u64,
}

impl MultiAxisIndex {
    pub fn new() -> Self {
        Self {
            generation: 1,
            ..Self::default()
        }
    }

    #[inline]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[inline]
    pub fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }

    /// Idempotently indexes `assertion` across all four axes.
    /// Returns `true` if the assertion was newly inserted, `false` if already indexed.
    pub fn insert(&mut self, assertion: &Assertion, registry: &SlotSchemaRegistry) -> bool {
        if !self.indexed_assertions.insert(assertion.aid) {
            return false;
        }
        self.identity.insert(assertion);
        self.incidence.insert(assertion);
        self.causal.insert(assertion);
        self.slot.insert(assertion, registry);
        self.vector.insert(assertion, registry.subject_role());
        true
    }

    #[inline]
    pub fn contains(&self, aid: AssertionId) -> bool {
        self.indexed_assertions.contains(&aid)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.indexed_assertions.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.indexed_assertions.is_empty()
    }

    /// Deterministically builds a `MultiAxisIndex` from an arbitrary slice of assertions.
    pub fn rebuild_from_assertions<'a>(
        assertions: impl IntoIterator<Item = &'a Assertion>,
        registry: &SlotSchemaRegistry,
    ) -> Self {
        let mut index = Self::new();
        for assertion in assertions {
            index.insert(assertion, registry);
        }
        index
    }

    /// Deterministically rebuilds all four indexes from recovered `.axseg` segments
    /// followed by replayed `.axwal` commit batches.
    pub fn rebuild_from_recovered(
        recovered: &RecoveredStorage,
        registry: &SlotSchemaRegistry,
    ) -> Self {
        let mut index = Self::new();
        for segment in &recovered.segments {
            for assertion in &segment.assertions {
                index.insert(assertion, registry);
            }
        }
        for batch in &recovered.replayed_batches {
            for assertion in &batch.assertions {
                index.insert(assertion, registry);
            }
        }
        index
    }
}
