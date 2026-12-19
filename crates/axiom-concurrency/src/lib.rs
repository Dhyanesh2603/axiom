//! Safe, zero-dependency causal concurrency layer for **Axiom**:
//! - Pure-Rust Epoch-Based Memory Reclamation ([`EpochCollector`], [`EpochGuard`])
//! - Leader-follower group-commit WAL pipeline ([`GroupCommitter`], [`GroupCommitStats`])
//! - Transactions as Ephemeral Frames ([`Transaction`]) with Hybrid Causal Concurrency Control
//! - Thread-safe façade ([`ConcurrentAxiom`])

#![forbid(unsafe_code)]

pub mod concurrent;
pub mod ebr;
pub mod group_commit;
pub mod tx;

pub use concurrent::ConcurrentAxiom;
pub use ebr::{EbrStats, EpochCollector, EpochGuard};
pub use group_commit::{GroupCommitStats, GroupCommitter};
pub use tx::Transaction;
