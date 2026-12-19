//! Homoiconic system meta-assertions persisting `SlotSchemaRegistry`, `PolicyTable`,
//! and frame-policy assignments inside Axiom's own causal fabric.

use crate::assertion::{Assertion, AssertionOp};
use crate::atom::{Atom, Literal};
use crate::error::AxiomError;
use crate::frame::{LatticeOp, ResolutionPolicy};
use crate::id::{AssertionId, FrameId, Identity, KindId, PolicyId, RoleId};
use crate::slot::SlotKeySpec;
use crate::time::HlcTimestamp;

pub const META_KIND_SLOT_SCHEMA_LABEL: &str = "axiom:meta:slot_schema";
pub const META_KIND_POLICY_DEF_LABEL: &str = "axiom:meta:policy_def";
pub const META_KIND_POLICY_OVERRIDE_LABEL: &str = "axiom:meta:policy_override";
pub const META_KIND_FRAME_POLICY_LABEL: &str = "axiom:meta:frame_policy";

pub const META_ROLE_TARGET_KIND_LABEL: &str = "axiom:meta:target_kind";
pub const META_ROLE_SLOT_SPEC_LABEL: &str = "axiom:meta:slot_spec";
pub const META_ROLE_POLICY_ID_LABEL: &str = "axiom:meta:policy_id";
pub const META_ROLE_RESOLUTION_LABEL: &str = "axiom:meta:resolution";
pub const META_ROLE_FRAME_ID_LABEL: &str = "axiom:meta:frame_id";
pub const META_ACTOR_SYSTEM_LABEL: &str = "axiom:meta:system";

#[inline]
pub const fn meta_kind_slot_schema() -> KindId {
    KindId::from_label(META_KIND_SLOT_SCHEMA_LABEL)
}

#[inline]
pub const fn meta_kind_policy_def() -> KindId {
    KindId::from_label(META_KIND_POLICY_DEF_LABEL)
}

#[inline]
pub const fn meta_kind_policy_override() -> KindId {
    KindId::from_label(META_KIND_POLICY_OVERRIDE_LABEL)
}

#[inline]
pub const fn meta_kind_frame_policy() -> KindId {
    KindId::from_label(META_KIND_FRAME_POLICY_LABEL)
}

#[inline]
pub const fn meta_role_target_kind() -> RoleId {
    RoleId::from_label(META_ROLE_TARGET_KIND_LABEL)
}

#[inline]
pub const fn meta_role_slot_spec() -> RoleId {
    RoleId::from_label(META_ROLE_SLOT_SPEC_LABEL)
}

#[inline]
pub const fn meta_role_policy_id() -> RoleId {
    RoleId::from_label(META_ROLE_POLICY_ID_LABEL)
}

#[inline]
pub const fn meta_role_resolution() -> RoleId {
    RoleId::from_label(META_ROLE_RESOLUTION_LABEL)
}

#[inline]
pub const fn meta_role_frame_id() -> RoleId {
    RoleId::from_label(META_ROLE_FRAME_ID_LABEL)
}

#[inline]
pub const fn meta_actor_system() -> Identity {
    Identity::from_label(META_ACTOR_SYSTEM_LABEL)
}

/// Returns `true` if `kind` is one of Axiom's reserved homoiconic meta-assertion kinds.
#[inline]
pub fn is_meta_kind(kind: KindId) -> bool {
    kind == meta_kind_slot_schema()
        || kind == meta_kind_policy_def()
        || kind == meta_kind_policy_override()
        || kind == meta_kind_frame_policy()
}

/// Structured representation of a homoiconic system meta-assertion stored in `Main`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaRecord {
    SlotSchema {
        kind: KindId,
        spec: SlotKeySpec,
    },
    PolicyDef {
        policy: PolicyId,
        default_resolution: ResolutionPolicy,
    },
    PolicyOverride {
        policy: PolicyId,
        kind: KindId,
        resolution: ResolutionPolicy,
    },
    FramePolicy {
        frame: FrameId,
        policy: PolicyId,
    },
}

impl MetaRecord {
    /// Builds a canonical immutable meta-assertion carrying this record.
    pub fn into_assertion(
        self,
        aid: AssertionId,
        t_assert: HlcTimestamp,
        supersedes: impl IntoIterator<Item = AssertionId>,
    ) -> Result<Assertion, AxiomError> {
        let mut builder = match self {
            Self::SlotSchema { kind, spec } => Assertion::builder(
                aid,
                meta_kind_slot_schema(),
                AssertionOp::Assert,
                t_assert,
                meta_actor_system(),
            )
            .bind(meta_role_target_kind(), Atom::reference(kind.as_identity()))
            .bind(
                meta_role_slot_spec(),
                Atom::utf8(encode_slot_key_spec(&spec)),
            ),
            Self::PolicyDef {
                policy,
                default_resolution,
            } => Assertion::builder(
                aid,
                meta_kind_policy_def(),
                AssertionOp::Assert,
                t_assert,
                meta_actor_system(),
            )
            .bind(meta_role_policy_id(), Atom::reference(policy.as_identity()))
            .bind(
                meta_role_resolution(),
                Atom::utf8(encode_resolution_policy(default_resolution)),
            ),
            Self::PolicyOverride {
                policy,
                kind,
                resolution,
            } => Assertion::builder(
                aid,
                meta_kind_policy_override(),
                AssertionOp::Assert,
                t_assert,
                meta_actor_system(),
            )
            .bind(meta_role_policy_id(), Atom::reference(policy.as_identity()))
            .bind(meta_role_target_kind(), Atom::reference(kind.as_identity()))
            .bind(
                meta_role_resolution(),
                Atom::utf8(encode_resolution_policy(resolution)),
            ),
            Self::FramePolicy { frame, policy } => Assertion::builder(
                aid,
                meta_kind_frame_policy(),
                AssertionOp::Assert,
                t_assert,
                meta_actor_system(),
            )
            .bind(meta_role_frame_id(), Atom::reference(frame.as_identity()))
            .bind(meta_role_policy_id(), Atom::reference(policy.as_identity())),
        };
        for prev in supersedes {
            builder = builder.supersede(prev);
        }
        builder.build()
    }

    /// Parses an `Assertion` into a `MetaRecord` if it is a valid active meta-assertion.
    pub fn decode(assertion: &Assertion) -> Option<Self> {
        if assertion.op != AssertionOp::Assert {
            return None;
        }
        if assertion.kind == meta_kind_slot_schema() {
            let kind = KindId::from_identity(
                assertion
                    .bindings
                    .get(&meta_role_target_kind())?
                    .as_ref_id()?,
            );
            let spec_str = match assertion.bindings.get(&meta_role_slot_spec())? {
                Atom::Lit(Literal::Utf8(s)) => s.as_str(),
                _ => return None,
            };
            let spec = decode_slot_key_spec(spec_str)?;
            Some(Self::SlotSchema { kind, spec })
        } else if assertion.kind == meta_kind_policy_def() {
            let policy = PolicyId::from_identity(
                assertion
                    .bindings
                    .get(&meta_role_policy_id())?
                    .as_ref_id()?,
            );
            let res_str = match assertion.bindings.get(&meta_role_resolution())? {
                Atom::Lit(Literal::Utf8(s)) => s.as_str(),
                _ => return None,
            };
            let default_resolution = decode_resolution_policy(res_str)?;
            Some(Self::PolicyDef {
                policy,
                default_resolution,
            })
        } else if assertion.kind == meta_kind_policy_override() {
            let policy = PolicyId::from_identity(
                assertion
                    .bindings
                    .get(&meta_role_policy_id())?
                    .as_ref_id()?,
            );
            let kind = KindId::from_identity(
                assertion
                    .bindings
                    .get(&meta_role_target_kind())?
                    .as_ref_id()?,
            );
            let res_str = match assertion.bindings.get(&meta_role_resolution())? {
                Atom::Lit(Literal::Utf8(s)) => s.as_str(),
                _ => return None,
            };
            let resolution = decode_resolution_policy(res_str)?;
            Some(Self::PolicyOverride {
                policy,
                kind,
                resolution,
            })
        } else if assertion.kind == meta_kind_frame_policy() {
            let frame =
                FrameId::from_identity(assertion.bindings.get(&meta_role_frame_id())?.as_ref_id()?);
            let policy = PolicyId::from_identity(
                assertion
                    .bindings
                    .get(&meta_role_policy_id())?
                    .as_ref_id()?,
            );
            Some(Self::FramePolicy { frame, policy })
        } else {
            None
        }
    }
}

/// Encodes a [`SlotKeySpec`] into a canonical UTF-8 string.
pub fn encode_slot_key_spec(spec: &SlotKeySpec) -> String {
    match spec {
        SlotKeySpec::DefaultRule => "default".to_owned(),
        SlotKeySpec::UniquePerAssertion => "unique".to_owned(),
        SlotKeySpec::Roles(roles) => {
            let parts: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
            format!("roles:{}", parts.join(","))
        }
    }
}

/// Decodes a canonical UTF-8 string into a [`SlotKeySpec`].
pub fn decode_slot_key_spec(s: &str) -> Option<SlotKeySpec> {
    if s == "default" {
        return Some(SlotKeySpec::DefaultRule);
    }
    if s == "unique" {
        return Some(SlotKeySpec::UniquePerAssertion);
    }
    let rest = s.strip_prefix("roles:")?;
    if rest.is_empty() {
        return Some(SlotKeySpec::Roles(Default::default()));
    }
    let mut roles = std::collections::BTreeSet::new();
    for hex in rest.split(',') {
        let raw = u128::from_str_radix(hex, 16).ok()?;
        roles.insert(RoleId::from_u128(raw));
    }
    Some(SlotKeySpec::Roles(roles))
}

/// Encodes a [`ResolutionPolicy`] into a canonical UTF-8 string.
pub fn encode_resolution_policy(policy: ResolutionPolicy) -> &'static str {
    match policy {
        ResolutionPolicy::Strict => "strict",
        ResolutionPolicy::LastWriteWins => "lww",
        ResolutionPolicy::Coexist => "coexist",
        ResolutionPolicy::Lattice(LatticeOp::MaxInt) => "lattice:max_int",
        ResolutionPolicy::Lattice(LatticeOp::MinInt) => "lattice:min_int",
        ResolutionPolicy::Lattice(LatticeOp::SumInt) => "lattice:sum_int",
        ResolutionPolicy::Lattice(LatticeOp::UnionAtoms) => "lattice:union_atoms",
    }
}

/// Decodes a canonical UTF-8 string into a [`ResolutionPolicy`].
pub fn decode_resolution_policy(s: &str) -> Option<ResolutionPolicy> {
    match s {
        "strict" => Some(ResolutionPolicy::Strict),
        "lww" => Some(ResolutionPolicy::LastWriteWins),
        "coexist" => Some(ResolutionPolicy::Coexist),
        "lattice:max_int" => Some(ResolutionPolicy::Lattice(LatticeOp::MaxInt)),
        "lattice:min_int" => Some(ResolutionPolicy::Lattice(LatticeOp::MinInt)),
        "lattice:sum_int" => Some(ResolutionPolicy::Lattice(LatticeOp::SumInt)),
        "lattice:union_atoms" => Some(ResolutionPolicy::Lattice(LatticeOp::UnionAtoms)),
        _ => None,
    }
}
