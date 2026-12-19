use std::collections::BTreeSet;

use axiom_codec::{SEGMENT_FORMAT_VERSION, SEGMENT_FORMAT_VERSION_V2};
use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, HlcClock, Identity, KindId, RoleId};
use axiom_storage::{MemVfs, Vfs, read_segment, segment_filename, write_segment, write_segment_v2};

#[test]
fn segment_v2_compresses_dramatically_and_preserves_v1_compat() {
    let mut clock = HlcClock::new(1);
    let actor = Identity::from_label("actor:compactor");
    let k_edge = KindId::from_label("bench:edge");
    let k_singleton = KindId::from_label("rare:oneoff");
    let r_parent = RoleId::from_label("parent");
    let r_child = RoleId::from_label("child");

    let mut assertions = Vec::with_capacity(1002);
    for i in 0..1000u128 {
        let a = Assertion::builder(
            AssertionId::from_u128(i + 1),
            k_edge,
            AssertionOp::Assert,
            clock.tick(10_000 + i as u64),
            actor,
        )
        .bind(r_parent, Atom::reference(Identity::from_u128((i % 20) + 1)))
        .bind(r_child, Atom::reference(Identity::from_u128(i + 10_000)))
        .build()
        .unwrap();
        assertions.push(a);
    }
    // Add 2 rare singleton assertions that fall back to Raw blocks inside the same v2 segment.
    for j in 0..2u128 {
        assertions.push(
            Assertion::builder(
                AssertionId::from_u128(50_000 + j),
                k_singleton,
                AssertionOp::Assert,
                clock.tick(20_000 + j as u64),
                actor,
            )
            .bind(RoleId::from_label("note"), Atom::utf8("singleton"))
            .build()
            .unwrap(),
        );
    }

    let vfs = MemVfs::new();
    write_segment(&vfs, 1, &assertions, 128).unwrap();
    write_segment_v2(&vfs, 2, &assertions, 128).unwrap();

    let v1_len = vfs.read_all(&segment_filename(1)).unwrap().len();
    let v2_len = vfs.read_all(&segment_filename(2)).unwrap().len();
    let savings_pct = (1.0 - (v2_len as f64 / v1_len as f64)) * 100.0;
    println!("v1={v1_len}B, v2={v2_len}B, savings={savings_pct:.1}%");
    assert!(
        savings_pct >= 35.0,
        "expected >=35% compression savings in .axseg v2, got {savings_pct:.1}% (v1={v1_len}, v2={v2_len})"
    );

    // Both v1 and v2 load cleanly and yield the exact same logical set of assertions.
    let loaded_v1 = read_segment(&vfs, 1).unwrap();
    let loaded_v2 = read_segment(&vfs, 2).unwrap();
    assert_eq!(loaded_v1.header.format_version, SEGMENT_FORMAT_VERSION);
    assert_eq!(loaded_v2.header.format_version, SEGMENT_FORMAT_VERSION_V2);
    assert!(loaded_v2.archetype_block_count() >= 8);

    let set_v1: BTreeSet<_> = loaded_v1.assertions.iter().map(|a| a.aid).collect();
    let set_v2: BTreeSet<_> = loaded_v2.assertions.iter().map(|a| a.aid).collect();
    assert_eq!(set_v1, set_v2);
}
