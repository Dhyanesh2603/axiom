use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, AxiomError, FrameId, Identity, KindId, LatticeOp,
    PolicyId, ResolutionPolicy, RoleId, SlotKeySpec, ValidInterval,
};
use axiom_engine::{AxiomEngine, EngineConfig, EngineError};
use axiom_storage::MemVfs;

#[test]
fn index_generation_bumps_on_schema_and_gc_rebuilds() {
    let mut engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:gen-bump")),
    )
    .unwrap();
    let g1 = engine.index().generation();
    engine.register_slot_key(
        KindId::from_label("k:slot"),
        SlotKeySpec::roles([RoleId::from_label("subject")]),
    );
    let g2 = engine.index().generation();
    assert!(g2 > g1, "expected generation bump {g1} -> {g2}");

    engine.gc_compact().unwrap();
    let g3 = engine.index().generation();
    assert!(g3 > g2, "expected generation bump {g2} -> {g3}");
}

#[test]
fn lattice_merge_rejects_extra_non_slot_role_absent_from_first_assertion() {
    let mut engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:lat-extra")),
    )
    .unwrap();
    let main = engine.main_frame();
    let k = KindId::from_label("metric:score");
    let r_sub = RoleId::from_label("subject");
    let r_val = RoleId::from_label("val");
    let r_extra = RoleId::from_label("extra");
    let actor = Identity::from_label("actor:lat");
    engine.register_slot_key(k, SlotKeySpec::roles([r_sub]));

    let lat_pol = PolicyId::from_label("pol:lat-max");
    engine.define_policy(lat_pol, ResolutionPolicy::Lattice(LatticeOp::MaxInt));
    engine.set_frame_policy(main, lat_pol).unwrap();

    let branch = FrameId::from_label("frame:branch");
    engine.fork(main, branch).unwrap();

    // First assertion (lower aid/ts) lacks `r_extra`; second assertion has `r_extra`!
    let t1 = engine.clock().tick(10);
    let a1 = Assertion::builder(AssertionId::from_u128(1), k, AssertionOp::Assert, t1, actor)
        .bind(r_sub, Atom::utf8("s1"))
        .bind(r_val, Atom::int64(10))
        .build()
        .unwrap();
    engine.append(main, a1).unwrap();

    let t2 = engine.clock().tick(11);
    let a2 = Assertion::builder(AssertionId::from_u128(2), k, AssertionOp::Assert, t2, actor)
        .bind(r_sub, Atom::utf8("s1"))
        .bind(r_val, Atom::int64(20))
        .bind(r_extra, Atom::utf8("surprise"))
        .build()
        .unwrap();
    engine.append(branch, a2).unwrap();

    // Should reject because BOTH `r_val` and `r_extra` differ across the conflicting set.
    let err = engine.merge(main, branch, actor).unwrap_err();
    assert!(
        matches!(
            err,
            EngineError::Core(AxiomError::InvalidLatticeMerge { .. })
        ),
        "expected InvalidLatticeMerge, got {err:?}"
    );
}

#[test]
fn cherry_pick_does_not_supersede_disjoint_valid_time_claim() {
    let mut engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:cp-bitemp")),
    )
    .unwrap();
    let main = engine.main_frame();
    let k = KindId::from_label("emp:title");
    let r_sub = RoleId::from_label("subject");
    let r_val = RoleId::from_label("value");
    let actor = Identity::from_label("actor:hr");
    let e = Identity::from_label("Emp#1");
    engine.register_slot_key(k, SlotKeySpec::roles([r_sub]));

    let b = FrameId::from_label("frame:future");
    engine.fork(main, b).unwrap();

    // Base claim valid [100, 200) on branch and superseded on branch by [100, 200).
    let t1 = engine.clock().tick(10);
    let base_a = Assertion::builder(
        AssertionId::from_label("cp-base"),
        k,
        AssertionOp::Assert,
        t1,
        actor,
    )
    .bind(r_sub, Atom::reference(e))
    .bind(r_val, Atom::utf8("intern"))
    .valid_interval(ValidInterval::new(100, 200).unwrap())
    .build()
    .unwrap();
    engine.append(b, base_a).unwrap();

    let t2 = engine.clock().tick(11);
    let upd_a = Assertion::builder(
        AssertionId::from_label("cp-upd"),
        k,
        AssertionOp::Assert,
        t2,
        actor,
    )
    .bind(r_sub, Atom::reference(e))
    .bind(r_val, Atom::utf8("engineer"))
    .valid_interval(ValidInterval::new(100, 200).unwrap())
    .supersedes([AssertionId::from_label("cp-base")])
    .build()
    .unwrap();
    engine.append(b, upd_a).unwrap();

    // On main, an active claim valid [500, 600) is DISJOINT from [100, 200).
    let t3 = engine.clock().tick(12);
    let disjoint = Assertion::builder(
        AssertionId::from_label("main-disjoint"),
        k,
        AssertionOp::Assert,
        t3,
        actor,
    )
    .bind(r_sub, Atom::reference(e))
    .bind(r_val, Atom::utf8("director"))
    .valid_interval(ValidInterval::new(500, 600).unwrap())
    .build()
    .unwrap();
    engine.append(main, disjoint).unwrap();

    let picked = engine
        .cherry_pick(main, &[AssertionId::from_label("cp-upd")], actor)
        .unwrap();
    assert_eq!(picked.picked_map.len(), 1);
    let doc = engine.project_document(main, e).unwrap();
    let vals = doc.fields.get(&(k, r_val)).unwrap();
    assert!(
        vals.contains(&Atom::utf8("director")),
        "disjoint [500, 600) claim must NOT be superseded by cherry-picked [100, 200) claim: {vals:?}"
    );
    assert!(vals.contains(&Atom::utf8("engineer")));
}
