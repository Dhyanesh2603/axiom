use std::collections::{BTreeMap, BTreeSet};

use crate::assertion::Assertion;
use crate::atom::Atom;
use crate::id::{AssertionId, KindId, RoleId};

/// Declarative rule specifying which roles identify a unique logical slot for a `KindId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotKeySpec {
    /// Logical slot is defined by the values bound to this exact set of roles.
    Roles(BTreeSet<RoleId>),
    /// Append-only event/log semantics: every assertion occupies its own unique slot (`{aid}`).
    UniquePerAssertion,
    /// Fallback rule: `{subject_role}` if present, else all `Ref`-typed roles, else `{aid}`.
    DefaultRule,
}

impl SlotKeySpec {
    pub fn roles(roles: impl IntoIterator<Item = RoleId>) -> Self {
        Self::Roles(roles.into_iter().collect())
    }
}

/// Canonical logical slot key used for conflict detection and frame merges.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SlotKey {
    /// Keyed by `(kind, sorted (role, atom) pairs)`.
    Keyed {
        kind: KindId,
        components: Vec<(RoleId, Atom)>,
    },
    /// Unique per assertion (never conflicts with any other assertion).
    Unique { kind: KindId, aid: AssertionId },
}

impl SlotKey {
    pub const fn kind(&self) -> KindId {
        match self {
            Self::Keyed { kind, .. } | Self::Unique { kind, .. } => *kind,
        }
    }
}

/// Registry mapping `KindId`s to their declarative [`SlotKeySpec`].
#[derive(Debug, Clone)]
pub struct SlotSchemaRegistry {
    subject_role: RoleId,
    specs: BTreeMap<KindId, SlotKeySpec>,
}

impl Default for SlotSchemaRegistry {
    fn default() -> Self {
        Self::new(RoleId::from_label("subject"))
    }
}

impl SlotSchemaRegistry {
    pub fn new(subject_role: RoleId) -> Self {
        let mut specs = BTreeMap::new();
        specs.insert(
            crate::meta::meta_kind_slot_schema(),
            SlotKeySpec::roles([crate::meta::meta_role_target_kind()]),
        );
        specs.insert(
            crate::meta::meta_kind_policy_def(),
            SlotKeySpec::roles([crate::meta::meta_role_policy_id()]),
        );
        specs.insert(
            crate::meta::meta_kind_policy_override(),
            SlotKeySpec::roles([
                crate::meta::meta_role_policy_id(),
                crate::meta::meta_role_target_kind(),
            ]),
        );
        specs.insert(
            crate::meta::meta_kind_frame_policy(),
            SlotKeySpec::roles([crate::meta::meta_role_frame_id()]),
        );
        specs.insert(
            crate::sequence::kind_seq_elem(),
            SlotKeySpec::UniquePerAssertion,
        );
        Self {
            subject_role,
            specs,
        }
    }

    pub const fn subject_role(&self) -> RoleId {
        self.subject_role
    }

    pub fn register(&mut self, kind: KindId, spec: SlotKeySpec) {
        self.specs.insert(kind, spec);
    }

    pub fn spec_for(&self, kind: KindId) -> &SlotKeySpec {
        self.specs.get(&kind).unwrap_or(&SlotKeySpec::DefaultRule)
    }

    /// Computes the canonical [`SlotKey`] for `assertion` under this registry.
    pub fn slot_key_for(&self, assertion: &Assertion) -> SlotKey {
        match self.spec_for(assertion.kind) {
            SlotKeySpec::UniquePerAssertion => SlotKey::Unique {
                kind: assertion.kind,
                aid: assertion.aid,
            },
            SlotKeySpec::Roles(roles) => {
                let components: Vec<(RoleId, Atom)> = roles
                    .iter()
                    .filter_map(|role| {
                        assertion
                            .bindings
                            .get(role)
                            .map(|atom| (*role, atom.clone()))
                    })
                    .collect();
                if components.is_empty() {
                    SlotKey::Unique {
                        kind: assertion.kind,
                        aid: assertion.aid,
                    }
                } else {
                    SlotKey::Keyed {
                        kind: assertion.kind,
                        components,
                    }
                }
            }
            SlotKeySpec::DefaultRule => {
                if let Some(atom) = assertion.bindings.get(&self.subject_role) {
                    return SlotKey::Keyed {
                        kind: assertion.kind,
                        components: vec![(self.subject_role, atom.clone())],
                    };
                }
                let ref_components: Vec<(RoleId, Atom)> = assertion
                    .bindings
                    .iter()
                    .filter(|(_, atom)| atom.is_ref())
                    .map(|(role, atom)| (*role, atom.clone()))
                    .collect();
                if ref_components.is_empty() {
                    SlotKey::Unique {
                        kind: assertion.kind,
                        aid: assertion.aid,
                    }
                } else {
                    SlotKey::Keyed {
                        kind: assertion.kind,
                        components: ref_components,
                    }
                }
            }
        }
    }
}
