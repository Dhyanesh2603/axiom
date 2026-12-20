//! Unified `MultiAxisIndex` coordinating all four v1 indexes and deterministic rebuild.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use axiom_core::{Assertion, AssertionId, SlotSchemaRegistry};
use axiom_storage::RecoveredStorage;

use crate::causal::CausalDagIndex;
use crate::identity::IdentityIndex;
use crate::incidence::IncidenceIndex;
use crate::slot::SlotKeyIndex;
use crate::vector::VectorIndex;

static NEXT_INDEX_INSTANCE: AtomicU64 = AtomicU64::new(1);

/// Unified index bundle with idempotent insertion and exact recovery rebuild.
#[derive(Debug, Clone)]
pub struct MultiAxisIndex {
    pub identity: IdentityIndex,
    pub incidence: IncidenceIndex,
    pub causal: CausalDagIndex,
    pub slot: SlotKeyIndex,
    pub vector: VectorIndex,
    indexed_assertions: BTreeSet<AssertionId>,
    instance_id: u64,
    generation: u64,
}

impl PartialEq for MultiAxisIndex {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
            && self.incidence == other.incidence
            && self.causal == other.causal
            && self.slot == other.slot
            && self.vector == other.vector
            && self.indexed_assertions == other.indexed_assertions
            && self.generation == other.generation
    }
}

impl Eq for MultiAxisIndex {}

impl Default for MultiAxisIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiAxisIndex {
    pub fn new() -> Self {
        Self {
            identity: IdentityIndex::default(),
            incidence: IncidenceIndex::default(),
            causal: CausalDagIndex::default(),
            slot: SlotKeyIndex::default(),
            vector: VectorIndex::default(),
            indexed_assertions: BTreeSet::new(),
            instance_id: NEXT_INDEX_INSTANCE.fetch_add(1, Ordering::Relaxed),
            generation: 1,
        }
    }

    #[inline]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Unique `(instance_id, generation)` epoch identifying this exact dense `SeqId` mapping.
    #[inline]
    pub const fn epoch(&self) -> (u64, u64) {
        (self.instance_id, self.generation)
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
        for merge in &recovered.replayed_merges {
            for assertion in &merge.resolution_assertions {
                index.insert(assertion, registry);
            }
        }
        index
    }
}
