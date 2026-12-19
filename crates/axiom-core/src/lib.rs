//! Pure formal data model for **Axiom — Causal Hyper-Fabric Storage Engine**.
//!
//! This crate has zero external runtime dependencies and performs no I/O. It defines:
//! - [`Identity`] and strongly-typed homoiconic wrappers ([`AssertionId`], [`RoleId`],
//!   [`KindId`], [`FrameId`], [`PolicyId`])
//! - [`HlcTimestamp`], [`HlcClock`], and [`ValidInterval`]
//! - Canonical total-ordered [`Atom`] and [`Literal`] values
//! - Immutable n-ary [`Assertion`]s with separate `supersedes` and `causes` DAG links
//! - Declarative [`SlotKeySpec`], [`SlotKey`], and [`SlotSchemaRegistry`]
//! - Composable [`Frame`]s, [`CausalFrontier`], [`ResolutionPolicy`], and [`PolicyTable`]
//! - The in-memory reference model [`MemoryFabric`] enforcing Axioms 1–10

pub mod assertion;
pub mod atom;
pub mod error;
pub mod fabric;
pub mod frame;
pub mod id;
pub mod meta;
pub mod sequence;
pub mod slot;
pub mod time;

pub use assertion::{Assertion, AssertionBuilder, AssertionOp};
pub use atom::{Atom, CanonicalF32, CanonicalF64, Literal};
pub use error::{AxiomError, SlotConflict};
pub use fabric::{DocumentProjection, FrameDiff, MemoryFabric, MergeReport, TimelineEntry};
pub use frame::{
    CausalFrontier, CherryPickReport, Frame, FrameStack, LatticeOp, MergePreview,
    PlannedResolution, PolicyTable, RebaseReport, ResolutionPolicy, VisibilityScope,
    WorkloadProfile,
};
pub use id::{AssertionId, FrameId, Identity, KindId, PolicyId, RoleId};
pub use meta::{
    MetaRecord, decode_resolution_policy, decode_slot_key_spec, encode_resolution_policy,
    encode_slot_key_spec, is_meta_kind, meta_actor_system, meta_kind_frame_policy,
    meta_kind_policy_def, meta_kind_policy_override, meta_kind_slot_schema, meta_role_frame_id,
    meta_role_policy_id, meta_role_resolution, meta_role_slot_spec, meta_role_target_kind,
};
pub use sequence::{
    SEQ_KIND_ELEM_LABEL, SEQ_ROLE_AFTER_LABEL, SEQ_ROLE_ID_LABEL, SEQ_ROLE_VALUE_LABEL,
    SequenceElem, kind_seq_elem, materialize_rga, role_seq_after, role_seq_id, role_seq_value,
};
pub use slot::{SlotKey, SlotKeySpec, SlotSchemaRegistry};
pub use time::{HlcClock, HlcTimestamp, ValidInterval};
