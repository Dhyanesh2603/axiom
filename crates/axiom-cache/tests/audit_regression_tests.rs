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
