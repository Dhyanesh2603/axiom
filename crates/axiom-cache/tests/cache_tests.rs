use axiom_cache::{BufferPool, S3FifoCache, ScratchArena};
use axiom_storage::{MemVfs, Vfs, segment_filename};

#[test]
fn s3fifo_scan_resistance_and_strict_byte_budget() {
    let budget = 160 * 100; // fits 160 entries of 100 bytes
    let mut cache = S3FifoCache::<u64, Vec<u8>>::new(budget);

    // Warm 100 hot entries (accessed twice so they promote to Main).
    for key in 0..100u64 {
        cache.insert(key, vec![key as u8; 100], 100);
        assert!(cache.get(&key).is_some());
        assert!(cache.bytes_used() <= budget);
    }

    // Stream 5,000 one-hit sequential scan blocks (50x working set!).
    for scan_key in 10_000..15_000u64 {
        cache.insert(scan_key, vec![0xaa; 100], 100);
        assert!(cache.bytes_used() <= budget);
    }

    // Hot working set should survive the massive one-hit scan!
    let mut hot_hits = 0usize;
    for key in 0..100u64 {
        if cache.get(&key).is_some() {
            hot_hits += 1;
        }
    }
    assert!(
        hot_hits >= 80,
        "expected >=80% hot retention under scan pressure, got {hot_hits}/100"
    );
    assert!(cache.stats().evictions > 4_000);
}

#[test]
fn buffer_pool_caches_blocks_and_invalidates_segment() {
    let vfs = MemVfs::new();
    let payload = b"0123456789abcdef-axiom-v2-segment".to_vec();
    vfs.write_all(&segment_filename(1), &payload).unwrap();
    vfs.sync_file(&segment_filename(1)).unwrap();
    vfs.sync_dir().unwrap();

    let pool = BufferPool::new(vfs, 1024);
    let b1 = pool.get_or_load_block(1, 0, 16).unwrap();
    assert_eq!(&*b1, b"0123456789abcdef");
    let miss_stats = pool.stats();
    assert_eq!(miss_stats.misses, 2); // block miss + underlying segment miss

    let b2 = pool.get_or_load_block(1, 0, 16).unwrap();
    assert_eq!(&*b2, b"0123456789abcdef");
    assert_eq!(pool.stats().hits, 1);

    pool.invalidate_segment(1);
    assert_eq!(pool.stats().entries, 0);
    assert_eq!(pool.stats().bytes_used, 0);
}

#[test]
fn scratch_arena_reuses_buffers_within_bounds() {
    let mut arena = ScratchArena::new(2, 4096);
    let mut b = arena.acquire(256);
    b.extend_from_slice(b"hello");
    arena.release(b);
    assert_eq!(arena.retained_count(), 1);

    let reused = arena.acquire(128);
    assert!(reused.is_empty());
    assert!(reused.capacity() >= 256);
}
