use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, AxiomError, FrameId, HlcClock, HlcTimestamp,
    Identity, KindId, LatticeOp, MemoryFabric, PolicyId, ResolutionPolicy, RoleId, SlotKeySpec,
};

#[test]
fn hlc_rollover_does_not_panic_and_validate_local_rejects_max_ts() {
    let mut clk = HlcClock::new(1);
    let near_max = HlcTimestamp::new(100, u32::MAX, 2);
    let next = clk.observe(near_max, 100);
    assert_eq!(next.physical_ms, 101);
    assert_eq!(next.logical, 0);

    let max_ts = HlcTimestamp::new(u64::MAX, u32::MAX, 2);
    let sat = clk.observe(max_ts, u64::MAX);
    assert_eq!(sat.physical_ms, u64::MAX);
    assert_eq!(sat.logical, u32::MAX);
    let sat_tick = clk.tick(u64::MAX);
    assert_eq!(sat_tick.physical_ms, u64::MAX);
    assert_eq!(sat_tick.logical, u32::MAX);

    let bad_build = Assertion::builder(
        AssertionId::from_label("bad-hlc"),
        KindId::from_label("k:test"),
        AssertionOp::Assert,
        max_ts,
        Identity::from_label("actor:evil"),
    )
    .bind(RoleId::from_label("subject"), Atom::int64(1))
    .build();
    assert!(matches!(bad_build, Err(AxiomError::ClockOverflow)));
}

#[test]
fn lattice_merge_detects_extra_non_slot_role_absent_from_first_assertion() {
    let mut fabric = MemoryFabric::new();
    let mut clk = HlcClock::new(1);
    let main = fabric.main_frame();
    let k = KindId::from_label("metric:score");
    let r_sub = RoleId::from_label("subject");
    let r_val = RoleId::from_label("val");
    let r_note = RoleId::from_label("note");
    let actor = Identity::from_label("actor:m");

    fabric.slots.register(k, SlotKeySpec::roles([r_sub]));
    let policy = PolicyId::from_label("pol:lat-max");
    fabric
        .policies
        .define(policy, ResolutionPolicy::Lattice(LatticeOp::MaxInt));
    fabric.set_frame_policy(main, policy).unwrap();
    let b = FrameId::from_label("frame:b");
    fabric.fork(main, b).unwrap();

    let t1 = clk.tick(10);
    let a1 = Assertion::builder(AssertionId::from_u128(1), k, AssertionOp::Assert, t1, actor)
        .bind(r_sub, Atom::utf8("s1"))
        .bind(r_val, Atom::int64(10))
        .build()
        .unwrap();
    fabric.append(main, a1).unwrap();

    let t2 = clk.tick(11);
    let a2 = Assertion::builder(AssertionId::from_u128(2), k, AssertionOp::Assert, t2, actor)
        .bind(r_sub, Atom::utf8("s1"))
        .bind(r_val, Atom::int64(20))
        .bind(r_note, Atom::utf8("extra"))
        .build()
        .unwrap();
    fabric.append(b, a2).unwrap();

    let err = fabric.merge(main, b, actor, &mut clk).unwrap_err();
    assert!(
        matches!(err, AxiomError::InvalidLatticeMerge { .. }),
        "expected InvalidLatticeMerge, got {err:?}"
    );
}
