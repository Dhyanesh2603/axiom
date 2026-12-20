//! S3-FIFO-backed immutable segment block cache (`BufferPool<V: Vfs>`).

use std::sync::{Arc, Mutex};

use axiom_storage::{StorageError, Vfs, segment_filename};

use crate::s3fifo::{CacheStats, S3FifoCache};

/// Default buffer-pool memory budget: 16 MiB.
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 16 * 1024 * 1024;

/// Cache key identifying either a full immutable `.axseg` segment or a block slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockKey {
    pub segment_id: u64,
    pub block_offset: u64,
    pub block_len: u32,
    pub is_full_segment: bool,
}

/// Public snapshot of buffer-pool telemetry.
pub type PoolStats = CacheStats;

/// Thread-safe, byte-budgeted S3-FIFO cache over immutable `.axseg` segments/blocks.
#[derive(Debug, Clone)]
pub struct BufferPool<V: Vfs> {
    vfs: V,
    cache: Arc<Mutex<S3FifoCache<BlockKey, Arc<[u8]>>>>,
}

impl<V: Vfs> BufferPool<V> {
    pub fn new(vfs: V, budget_bytes: usize) -> Self {
        Self {
            vfs,
            cache: Arc::new(Mutex::new(S3FifoCache::new(budget_bytes))),
        }
    }

    pub fn stats(&self) -> PoolStats {
        self.cache.lock().expect("buffer pool lock").stats()
    }

    /// Returns cached bytes for an entire segment file (`block_offset = 0, block_len = 0`),
    /// reading from `Vfs` and inserting into S3-FIFO on miss.
    pub fn get_or_load_segment(&self, segment_id: u64) -> Result<Arc<[u8]>, StorageError> {
        let key = BlockKey {
            segment_id,
            block_offset: 0,
            block_len: 0,
            is_full_segment: true,
        };
        if let Some(hit) = self.cache.lock().expect("buffer pool lock").get(&key) {
            return Ok(Arc::clone(hit));
        }

        let filename = segment_filename(segment_id);
        let raw = self.vfs.read_all(&filename)?;
        let len = raw.len();
        let arc: Arc<[u8]> = Arc::from(raw);
        self.cache
            .lock()
            .expect("buffer pool lock")
            .insert(key, Arc::clone(&arc), len);
        Ok(arc)
    }

    /// Returns cached bytes for a specific block slice inside a segment.
    pub fn get_or_load_block(
        &self,
        segment_id: u64,
        block_offset: u64,
        block_len: u32,
    ) -> Result<Arc<[u8]>, StorageError> {
        let key = BlockKey {
            segment_id,
            block_offset,
            block_len,
            is_full_segment: false,
        };
        if let Some(hit) = self.cache.lock().expect("buffer pool lock").get(&key) {
            return Ok(Arc::clone(hit));
        }

        let seg = self.get_or_load_segment(segment_id)?;
        let start = usize::try_from(block_offset).map_err(|_| StorageError::CorruptSegment {
            segment_id,
            reason: "block_offset overflow".to_owned(),
        })?;
        let end = start.saturating_add(block_len as usize);
        if end > seg.len() {
            return Err(StorageError::CorruptSegment {
                segment_id,
                reason: format!(
                    "block slice {start}..{end} out of bounds (len={})",
                    seg.len()
                ),
            });
        }
        let slice: Arc<[u8]> = Arc::from(&seg[start..end]);
        self.cache
            .lock()
            .expect("buffer pool lock")
            .insert(key, Arc::clone(&slice), slice.len());
        Ok(slice)
    }

    /// Invalidates all cached entries belonging to `segment_id` (used after GC compaction).
    pub fn invalidate_segment(&self, segment_id: u64) {
        self.cache
            .lock()
            .expect("buffer pool lock")
            .retain(|key| key.segment_id != segment_id);
    }

    /// Drops every cached entry (retaining budget configuration).
    pub fn clear(&self) {
        self.cache
            .lock()
            .expect("buffer pool lock")
            .retain(|_| false);
    }
}
