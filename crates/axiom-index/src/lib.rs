//! Multi-axis in-memory indexes for **Axiom** v1:
//! - [`IdentityIndex`] (`Identity -> Assertions`) for document/object projections
//! - [`IncidenceIndex`] (`(Role, Atom)` and `(Kind, Role, Atom) -> Assertions`) for hypergraph traversals
//! - [`CausalDagIndex`] (bidirectional `supersedes` & `causes` adjacency) for closures, frontiers, lineage, and impact
//! - [`SlotKeyIndex`] (`SlotKey -> Assertions`) for fast strict conflict candidate lookup
//! - [`MultiAxisIndex`] uniting all four with idempotent insertion and deterministic recovery rebuild

pub mod bitmap;
pub mod causal;
pub mod identity;
pub mod incidence;
pub mod multi;
pub mod slot;
pub mod vector;

pub use bitmap::{CausalBitmap, SeqId};
pub use causal::CausalDagIndex;
pub use identity::IdentityIndex;
pub use incidence::IncidenceIndex;
pub use multi::MultiAxisIndex;
pub use slot::SlotKeyIndex;
pub use vector::{
    DistanceMetric, HNSW_EF_CONSTRUCTION, HNSW_EF_SEARCH, HNSW_M, HNSW_M_MAX0, VectorEntry,
    VectorIndex,
};
