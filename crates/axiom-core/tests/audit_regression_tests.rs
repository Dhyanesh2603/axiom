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

#[test]
fn merge_preserves_disjoint_valid_time_claim_and_set_frame_policy_blocks_pinned() {
    let mut fabric = MemoryFabric::new();
    let mut clk = HlcClock::new(1);
    let main = fabric.main_frame();
    let k = KindId::from_label("emp:role");
    let r_sub = RoleId::from_label("subject");
    let r_val = RoleId::from_label("val");
    let actor = Identity::from_label("actor:m2");
    fabric.slots.register(k, SlotKeySpec::roles([r_sub]));

    let lww = PolicyId::from_label("pol:lww");
    fabric.policies.define(lww, ResolutionPolicy::LastWriteWins);
    fabric.set_frame_policy(main, lww).unwrap();

    let branch = FrameId::from_label("frame:b2");
    fabric.fork(main, branch).unwrap();

    let t1 = clk.tick(10);
    fabric
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("t1"),
                k,
                AssertionOp::Assert,
                t1,
                actor,
            )
            .bind(r_sub, Atom::reference(Identity::from_label("E1")))
            .bind(r_val, Atom::utf8("overlap-old"))
            .valid_interval(axiom_core::ValidInterval::new(100, 200).unwrap())
            .build()
            .unwrap(),
        )
        .unwrap();
    let t2 = clk.tick(11);
    fabric
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("t2"),
                k,
                AssertionOp::Assert,
                t2,
                actor,
            )
            .bind(r_sub, Atom::reference(Identity::from_label("E1")))
            .bind(r_val, Atom::utf8("disjoint-keep"))
            .valid_interval(axiom_core::ValidInterval::new(500, 600).unwrap())
            .build()
            .unwrap(),
        )
        .unwrap();
    let s1 = clk.tick(12);
    fabric
        .append(
            branch,
            Assertion::builder(
                AssertionId::from_label("s1"),
                k,
                AssertionOp::Assert,
                s1,
                actor,
            )
            .bind(r_sub, Atom::reference(Identity::from_label("E1")))
            .bind(r_val, Atom::utf8("overlap-new"))
            .valid_interval(axiom_core::ValidInterval::new(150, 250).unwrap())
            .build()
            .unwrap(),
        )
        .unwrap();

    fabric.merge(main, branch, actor, &mut clk).unwrap();
    let doc = fabric
        .project_document(main, Identity::from_label("E1"))
        .unwrap();
    let vals = doc.fields.get(&(k, r_val)).unwrap();
    assert!(
        vals.contains(&Atom::utf8("disjoint-keep")),
        "disjoint [500, 600) assertion must survive LWW merge of [100,200) vs [150,250): {vals:?}"
    );
    assert!(vals.contains(&Atom::utf8("overlap-new")));

    let pinned = FrameId::from_label("frame:pinned");
    fabric.pin(main, pinned, None, None).unwrap();
    assert!(matches!(
        fabric.set_frame_policy(pinned, lww),
        Err(AxiomError::ReadOnlyPinnedFrame(_))
    ));
}
