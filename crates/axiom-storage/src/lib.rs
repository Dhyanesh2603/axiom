//! Durable storage engine primitives for **Axiom**:
//! - [`Vfs`] abstraction with real OS backend ([`OsVfs`]) and fault-injecting crash simulator ([`MemVfs`])
//! - Crash-safe Write-Ahead Log ([`Wal`], `.axwal`) with torn-write tail truncation
//! - Immutable Causal Segments ([`write_segment`], [`read_segment`], `.axseg`)
//! - Atomic generation-numbered Manifest ([`Manifest`], `.axman`)
//! - Unified [`StorageManager`] orchestrating recovery, commits, and segment sealing

pub mod blob;
pub mod error;
pub mod manifest;
pub mod segment;
pub mod store;
pub mod vfs;
pub mod wal;

pub use blob::{
    BLOB_HEADER_LEN, BLOB_MAGIC, BLOB_VERSION, BlobGcReport, BlobMeta, BlobStore,
    DEFAULT_BLOB_CHUNK_SIZE, DEFAULT_INLINE_BLOB_THRESHOLD, blob_filename,
};
pub use error::StorageError;
pub use manifest::{FrameDescriptor, Manifest, load_latest_manifest, write_manifest};
pub use segment::{LoadedSegment, read_segment, segment_filename, write_segment, write_segment_v2};
pub use store::{
    CompactionReport, RecoveredBatch, RecoveredFork, RecoveredMerge, RecoveredStorage,
    RecoveredWalOp, StorageManager, encode_batch_wal_entry, encode_drop_wal_entry,
    encode_fork_wal_entry, encode_merge_wal_entry,
};
pub use vfs::{MemVfs, OsVfs, Vfs};
pub use wal::{WAL_FILENAME, Wal, WalRecovery};
