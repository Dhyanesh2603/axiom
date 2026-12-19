//! Simulation configuration parameters and telemetry counters.

/// Configuration driving a single deterministic simulation run.
#[derive(Debug, Clone)]
pub struct SimConfig {
    pub seed: u64,
    pub steps: usize,
    pub entity_count: usize,
    pub max_frames: usize,
    pub auto_seal_threshold: Option<usize>,
    /// Numerator / 100 chance of injecting a sync fault + crash on an append step.
    pub fault_rate_pct: u64,
    /// Numerator / 100 chance of injecting a torn-write WAL tail + reopen.
    pub torn_tail_rate_pct: u64,
}

impl SimConfig {
    pub fn for_seed(seed: u64, steps: usize) -> Self {
        Self {
            seed,
            steps,
            entity_count: 6,
            max_frames: 5,
            auto_seal_threshold: Some(12),
            fault_rate_pct: 10,
            torn_tail_rate_pct: 8,
        }
    }
}

/// Deterministic summary counters collected during a simulation run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SimStats {
    pub seed: u64,
    pub steps_executed: usize,
    pub appends: usize,
    pub updates: usize,
    pub retracts: usize,
    pub hierarchy_edges: usize,
    pub events: usize,
    pub forks: usize,
    pub pins: usize,
    pub merges_ok: usize,
    pub merges_strict_rejected: usize,
    pub seals: usize,
    pub injected_sync_faults: usize,
    pub crashes_recovered: usize,
    pub torn_tails_recovered: usize,
    pub oracle_checks: usize,
}
