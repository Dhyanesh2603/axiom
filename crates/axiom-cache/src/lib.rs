//! Byte-budgeted **S3-FIFO** buffer pool and reusable scratch arenas for **Axiom** v2.

pub mod arena;
pub mod pool;
pub mod s3fifo;

pub use arena::ScratchArena;
pub use pool::{BlockKey, BufferPool, DEFAULT_CACHE_BUDGET_BYTES, PoolStats};
pub use s3fifo::{CacheStats, S3FifoCache};
