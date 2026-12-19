use axiom_cache::DEFAULT_CACHE_BUDGET_BYTES;
use axiom_core::Identity;

/// Configuration options for opening an [`crate::AxiomEngine`].
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Permanent 128-bit identifier for this Axiom database instance.
    pub db_id: Identity,
    /// Node identifier embedded into generated `HlcTimestamp`s.
    pub node_id: u32,
    /// When `Some(n)`, automatically seals an immutable `.axseg` v2 segment once
    /// at least `n` unsealed assertions have accumulated in RAM/WAL.
    pub auto_seal_threshold: Option<usize>,
    /// Maximum byte budget for the S3-FIFO segment/block `BufferPool`.
    pub cache_budget_bytes: usize,
}

impl EngineConfig {
    pub fn new(db_id: Identity) -> Self {
        Self {
            db_id,
            node_id: 1,
            auto_seal_threshold: None,
            cache_budget_bytes: DEFAULT_CACHE_BUDGET_BYTES,
        }
    }

    pub const fn with_node_id(mut self, node_id: u32) -> Self {
        self.node_id = node_id;
        self
    }

    pub const fn with_auto_seal_threshold(mut self, threshold: usize) -> Self {
        self.auto_seal_threshold = Some(threshold);
        self
    }

    pub const fn with_cache_budget_bytes(mut self, bytes: usize) -> Self {
        self.cache_budget_bytes = bytes;
        self
    }
}
