//! `(Role, Atom)` and `(Kind, Role, Atom)` incidence index for hypergraph traversals.

use std::collections::{BTreeMap, BTreeSet};

use axiom_core::{Assertion, AssertionId, Atom, KindId, RoleId};

/// Dual-axis incidence index supporting both kind-agnostic and kind-scoped role probes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncidenceIndex {
    by_role_atom: BTreeMap<(RoleId, Atom), BTreeSet<AssertionId>>,
    by_kind_role_atom: BTreeMap<(KindId, RoleId, Atom), BTreeSet<AssertionId>>,
}

impl IncidenceIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Indexes all `(role, atom)` bindings inside `assertion`.
    pub fn insert(&mut self, assertion: &Assertion) {
        for (&role, atom) in &assertion.bindings {
            self.by_role_atom
                .entry((role, atom.clone()))
                .or_default()
                .insert(assertion.aid);
            self.by_kind_role_atom
                .entry((assertion.kind, role, atom.clone()))
                .or_default()
                .insert(assertion.aid);
        }
    }

    /// Returns all assertion IDs where `role` binds `atom` (across any kind).
    pub fn lookup_role_atom(&self, role: RoleId, atom: &Atom) -> Option<&BTreeSet<AssertionId>> {
        self.by_role_atom.get(&(role, atom.clone()))
    }

    /// Returns all assertion IDs of `kind` where `role` binds `atom`.
    pub fn lookup_kind_role_atom(
        &self,
        kind: KindId,
        role: RoleId,
        atom: &Atom,
    ) -> Option<&BTreeSet<AssertionId>> {
        self.by_kind_role_atom.get(&(kind, role, atom.clone()))
    }

    #[inline]
    pub fn len_role_atom_keys(&self) -> usize {
        self.by_role_atom.len()
    }

    #[inline]
    pub fn len_kind_role_atom_keys(&self) -> usize {
        self.by_kind_role_atom.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_role_atom.is_empty()
    }
}
