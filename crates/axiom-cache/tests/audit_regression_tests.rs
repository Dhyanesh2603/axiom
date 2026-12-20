use axiom_cache::BufferPool;
use axiom_storage::{MemVfs, Vfs, segment_filename};

#[test]
fn buffer_pool_distinguishes_full_segment_from_zero_length_block() {
    let vfs = MemVfs::new();
    let payload = b"axiom-full-segment-payload".to_vec();
    vfs.write_all(&segment_filename(7), &payload).unwrap();
    vfs.sync_file(&segment_filename(7)).unwrap();
    vfs.sync_dir().unwrap();

    let pool = BufferPool::new(vfs, 4096);
    let full = pool.get_or_load_segment(7).unwrap();
    assert_eq!(&*full, payload.as_slice());

    let empty_block = pool.get_or_load_block(7, 0, 0).unwrap();
    assert!(
        empty_block.is_empty(),
        "get_or_load_block(7, 0, 0) must NOT collide with full-segment cache entry"
    );
    assert_eq!(&*pool.get_or_load_segment(7).unwrap(), payload.as_slice());
}

#[test]
fn s3fifo_handles_usize_max_budget_and_calls_retain_predicate_once_per_key() {
    let mut cache = axiom_cache::S3FifoCache::<u64, u8>::new(usize::MAX);
    cache.insert(1, 10, usize::MAX / 2 + 10);
    cache.insert(2, 20, usize::MAX / 2 + 10);
    assert_eq!(cache.bytes_used(), usize::MAX / 2 + 10);

    let mut calls = 0usize;
    cache.retain(|k| {
        calls += 1;
        *k != 1
    });
    assert!(
        calls <= 2,
        "expected <=1 predicate call per key, got {calls}"
    );
}
