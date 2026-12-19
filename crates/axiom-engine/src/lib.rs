//! Durable embedded **Axiom** engine uniting the formal data model, canonical binary
//! codec, crash-safe storage manager, and multi-axis indexes.

pub mod config;
pub mod engine;
pub mod error;

pub use config::EngineConfig;
pub use engine::AxiomEngine;
pub use error::EngineError;
