//! `SlotKey -> Assertions` index for fast conflict candidate lookup (Axiom 8).

use std::collections::{BTreeMap, BTreeSet};

use axiom_core::{Assertion, AssertionId, SlotKey, SlotSchemaRegistry};

/// Maps keyed [`SlotKey`]s to all indexed [`AssertionId`]s occupying that slot.
///
/// Assertions resolving to `SlotKey::Unique` (e.g. append-only events) are skipped
/// because they can never conflict with any other assertion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlotKeyIndex {
    slots: BTreeMap<SlotKey, BTreeSet<AssertionId>>,
}

impl SlotKeyIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts `assertion` if its resolved `SlotKey` is `SlotKey::Keyed`.
    pub fn insert(&mut self, assertion: &Assertion, registry: &SlotSchemaRegistry) {
        let key = registry.slot_key_for(assertion);
        if matches!(key, SlotKey::Keyed { .. }) {
            self.slots.entry(key).or_default().insert(assertion.aid);
        }
    }

    /// Returns all candidate assertion IDs sharing `key`.
    pub fn candidates_for(&self, key: &SlotKey) -> Option<&BTreeSet<AssertionId>> {
        self.slots.get(key)
    }

    #[inline]
    pub fn len_slots(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}
