//! Deterministic simulation and fault-injection harness for **Axiom**.
//!
//! Executes randomized multi-frame, bitemporal, crash-recovery, sync-failure,
//! and torn-write workloads against `AxiomEngine<MemVfs>` in lockstep with
//! the pure in-memory [`axiom_core::MemoryFabric`] oracle.

pub mod rng;
pub mod runner;
pub mod workload;

pub use rng::SimRng;
pub use runner::run_simulation;
pub use workload::{SimConfig, SimStats};
