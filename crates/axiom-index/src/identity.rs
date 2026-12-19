//! `Identity -> Assertions` index for fast entity/document projections.

use std::collections::{BTreeMap, BTreeSet};

use axiom_core::{Assertion, AssertionId, Identity};

/// Inverted index mapping every referenced [`Identity`] to all [`AssertionId`]s binding it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdentityIndex {
    postings: BTreeMap<Identity, BTreeSet<AssertionId>>,
}

impl IdentityIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Indexes every `Atom::Ref(id)` present in `assertion.bindings`.
    pub fn insert(&mut self, assertion: &Assertion) {
        for atom in assertion.bindings.values() {
            if let Some(id) = atom.as_ref_id() {
                self.postings.entry(id).or_default().insert(assertion.aid);
            }
        }
    }

    /// Returns all assertion IDs referencing `id`.
    pub fn lookup(&self, id: Identity) -> Option<&BTreeSet<AssertionId>> {
        self.postings.get(&id)
    }

    #[inline]
    pub fn len_identities(&self) -> usize {
        self.postings.len()
    }

    pub fn total_postings(&self) -> usize {
        self.postings.values().map(BTreeSet::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.postings.is_empty()
    }
}
