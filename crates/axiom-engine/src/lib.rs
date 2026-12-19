//! Durable embedded **Axiom** engine uniting the formal data model, canonical binary
//! codec, crash-safe dual-strata storage, S3-FIFO buffer pool, and bitmap-accelerated indexes.

pub mod config;
pub mod engine;
pub mod error;

pub use axiom_storage::CompactionReport;
pub use config::EngineConfig;
pub use engine::{
    AxiomEngine, DualStrataStats, FrameTxSnapshot, GcReport, NearestMatch, TxCommitReceipt,
    TxWaveItem,
};
pub use error::EngineError;
