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
pub mod slot;
pub mod time;

pub use assertion::{Assertion, AssertionBuilder, AssertionOp};
pub use atom::{Atom, CanonicalF32, CanonicalF64, Literal};
pub use error::{AxiomError, SlotConflict};
pub use fabric::{DocumentProjection, FrameDiff, MemoryFabric, MergeReport, TimelineEntry};
pub use frame::{CausalFrontier, Frame, LatticeOp, PolicyTable, ResolutionPolicy};
pub use id::{AssertionId, FrameId, Identity, KindId, PolicyId, RoleId};
pub use slot::{SlotKey, SlotKeySpec, SlotSchemaRegistry};
pub use time::{HlcClock, HlcTimestamp, ValidInterval};
