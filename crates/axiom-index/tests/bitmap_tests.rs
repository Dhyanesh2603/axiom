use axiom_index::{CausalBitmap, SeqId};

#[test]
fn causal_bitmap_cow_sharing_and_bitwise_ops() {
    let mut base = CausalBitmap::new();
    for i in 0..5_000u32 {
        assert!(base.insert(SeqId(i)));
    }
    assert!(!base.insert(SeqId(42)));
    assert_eq!(base.len(), 5_000);
    assert_eq!(base.chunk_count(), 2); // 0..4096 and 4096..8192

    let mut child = base.clone();
    // Mutating chunk 1 copies only chunk 1; chunk 0 remains Arc-shared!
    assert!(!child.insert(SeqId(4_999)));
    assert!(child.insert(SeqId(5_500)));

    let diff: Vec<u32> = child.difference_iter(&base).map(|s| s.0).collect();
    assert_eq!(diff, vec![5_500]);

    let back_diff: Vec<u32> = base.difference_iter(&child).map(|s| s.0).collect();
    assert!(back_diff.is_empty());

    let inter_len = base.intersection_iter(&child).count();
    assert_eq!(inter_len, 5_000);

    let mut empty = CausalBitmap::new();
    empty.union_with(&child);
    assert_eq!(empty, child);
}
