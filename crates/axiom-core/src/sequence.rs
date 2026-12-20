//! Causal ordered sequences (RGA CRDT) materialized deterministically over
//! homoiconic `axiom:seq:*` assertions with tombstone anchoring.

use std::collections::{BTreeMap, HashSet};

use crate::assertion::{Assertion, AssertionOp};
use crate::atom::{Atom, Literal};
use crate::id::{AssertionId, KindId, RoleId};

pub const SEQ_KIND_ELEM_LABEL: &str = "axiom:seq:elem";
pub const SEQ_ROLE_ID_LABEL: &str = "axiom:seq:id";
pub const SEQ_ROLE_AFTER_LABEL: &str = "axiom:seq:after";
pub const SEQ_ROLE_VALUE_LABEL: &str = "axiom:seq:value";

#[inline]
pub const fn kind_seq_elem() -> KindId {
    KindId::from_label(SEQ_KIND_ELEM_LABEL)
}

#[inline]
pub const fn role_seq_id() -> RoleId {
    RoleId::from_label(SEQ_ROLE_ID_LABEL)
}

#[inline]
pub const fn role_seq_after() -> RoleId {
    RoleId::from_label(SEQ_ROLE_AFTER_LABEL)
}

#[inline]
pub const fn role_seq_value() -> RoleId {
    RoleId::from_label(SEQ_ROLE_VALUE_LABEL)
}

/// Live element emitted by [`materialize_rga`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceElem {
    pub elem_id: AssertionId,
    pub value: Atom,
}

/// Deterministically materializes an ordered sequence from all `axiom:seq:elem`
/// assertions in a Frame's causal closure.
///
/// Tombstoned (deleted/superseded) elements remain in `all_seq_assertions` so
/// descendants anchored after them stay properly positioned, while only elements
/// present in `active_ids` are emitted in the returned vector.
///
/// Concurrent insertions sharing the same predecessor are ordered by descending
/// `(t_assert, aid)` so every replica converges identically regardless of merge order.
pub fn materialize_rga(
    all_seq_assertions: &[&Assertion],
    active_ids: &HashSet<AssertionId>,
) -> Vec<SequenceElem> {
    let k_elem = kind_seq_elem();
    let r_after = role_seq_after();
    let r_value = role_seq_value();

    let mut children: BTreeMap<Option<AssertionId>, Vec<&Assertion>> = BTreeMap::new();
    for &a in all_seq_assertions {
        if a.kind != k_elem || a.op != AssertionOp::Assert {
            continue;
        }
        let parent = match a.bindings.get(&r_after) {
            Some(Atom::Ref(id)) => Some(AssertionId::from_identity(*id)),
            Some(Atom::Lit(Literal::Null)) | None => None,
            _ => continue,
        };
        children.entry(parent).or_default().push(a);
    }

    for siblings in children.values_mut() {
        siblings.sort_by(|a, b| b.t_assert.cmp(&a.t_assert).then_with(|| b.aid.cmp(&a.aid)));
    }

    let mut out = Vec::with_capacity(active_ids.len().min(all_seq_assertions.len()));
    let mut visited: HashSet<AssertionId> = HashSet::with_capacity(all_seq_assertions.len());
    let mut stack: Vec<&Assertion> = Vec::new();

    if let Some(heads) = children.get(&None) {
        for &a in heads.iter().rev() {
            stack.push(a);
        }
    }

    while let Some(node) = stack.pop() {
        if !visited.insert(node.aid) {
            continue;
        }
        if active_ids.contains(&node.aid)
            && let Some(val) = node.bindings.get(&r_value)
        {
            out.push(SequenceElem {
                elem_id: node.aid,
                value: val.clone(),
            });
        }
        if let Some(kids) = children.get(&Some(node.aid)) {
            for &kid in kids.iter().rev() {
                stack.push(kid);
            }
        }
    }

    out
}
