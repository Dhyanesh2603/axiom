use axiom_core::Identity;

/// Configuration options for opening an [`crate::AxiomEngine`].
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Permanent 128-bit identifier for this Axiom database instance.
    pub db_id: Identity,
    /// Node identifier embedded into generated `HlcTimestamp`s.
    pub node_id: u32,
    /// When `Some(n)`, automatically seals an immutable `.axseg` segment once
    /// at least `n` unsealed assertions have accumulated in RAM/WAL.
    pub auto_seal_threshold: Option<usize>,
}

impl EngineConfig {
    pub fn new(db_id: Identity) -> Self {
        Self {
            db_id,
            node_id: 1,
            auto_seal_threshold: None,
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
}
