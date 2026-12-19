use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, AxiomError, FrameId, HlcClock, Identity, KindId,
    LatticeOp, Literal, MemoryFabric, PolicyId, ResolutionPolicy, RoleId, SlotKeySpec,
    ValidInterval,
};
use axiom_engine::{AxiomEngine, EngineConfig, EngineError};
use axiom_storage::MemVfs;

fn role(s: &str) -> RoleId {
    RoleId::from_label(s)
}
fn kind(s: &str) -> KindId {
    KindId::from_label(s)
}
fn aid(s: &str) -> AssertionId {
    AssertionId::from_label(s)
}
fn id(s: &str) -> Identity {
    Identity::from_label(s)
}

fn register_walkthrough_schema(engine: &mut AxiomEngine<MemVfs>) {
    engine.register_slot_key(
        kind("rel:contains"),
        SlotKeySpec::roles([role("parent"), role("child")]),
    );
    engine.register_slot_key(kind("event:review"), SlotKeySpec::UniquePerAssertion);
}

#[test]
fn durable_unification_walkthrough_across_seal_and_reopen() {
    let vfs = MemVfs::new();
    let config = EngineConfig::new(id("db:engine-walkthrough"));
    let doc9 = id("Doc#9");
    let folder2 = id("Folder#2");
    let user4 = id("User#4");
    let policy7 = id("Policy#7");

    let r_subject = role("subject");
    let r_value = role("value");
    let r_parent = role("parent");
    let r_child = role("child");
    let r_reviewer = role("reviewer");
    let r_target = role("target");
    let r_policy = role("policy");
    let r_verdict = role("verdict");

    let k_title = kind("attr:title");
    let k_status = kind("attr:status");
    let k_contains = kind("rel:contains");
    let k_review = kind("event:review");

    let f_draft = FrameId::from_label("frame:draft");
    let main;

    {
        let mut engine = AxiomEngine::open(vfs.clone(), config.clone()).unwrap();
        register_walkthrough_schema(&mut engine);
        main = engine.main_frame();

        let t1 = engine.clock().tick(100);
        let a1 = Assertion::builder(aid("A1"), k_title, AssertionOp::Assert, t1, user4)
            .bind(r_subject, Atom::reference(doc9))
            .bind(r_value, Atom::utf8("Q4 Architecture"))
            .build()
            .unwrap();
        let t2 = engine.clock().tick(101);
        let a2 = Assertion::builder(aid("A2"), k_status, AssertionOp::Assert, t2, user4)
            .bind(r_subject, Atom::reference(doc9))
            .bind(r_value, Atom::utf8("draft"))
            .build()
            .unwrap();
        let t3 = engine.clock().tick(102);
        let a3 = Assertion::builder(aid("A3"), k_contains, AssertionOp::Assert, t3, user4)
            .bind(r_parent, Atom::reference(folder2))
            .bind(r_child, Atom::reference(doc9))
            .bind(role("order"), Atom::int64(1))
            .build()
            .unwrap();
        engine.append_batch(main, &[a1, a2, a3]).unwrap();

        let t4 = engine.clock().tick(103);
        let a4 = Assertion::builder(aid("A4"), k_review, AssertionOp::Assert, t4, user4)
            .bind(r_reviewer, Atom::reference(user4))
            .bind(r_target, Atom::reference(doc9))
            .bind(r_policy, Atom::reference(policy7))
            .bind(r_verdict, Atom::utf8("approved"))
            .causes([aid("A1"), aid("A2")])
            .build()
            .unwrap();
        engine.append(main, a4).unwrap();

        // Seal mid-stream before state transition and fork!
        assert_eq!(engine.seal_segment().unwrap(), Some(1));

        let t5 = engine.clock().tick(104);
        let a5 = Assertion::builder(aid("A5"), k_status, AssertionOp::Assert, t5, user4)
            .bind(r_subject, Atom::reference(doc9))
            .bind(r_value, Atom::utf8("published"))
            .supersede(aid("A2"))
            .cause(aid("A4"))
            .build()
            .unwrap();
        engine.append(main, a5).unwrap();

        engine.fork(main, f_draft).unwrap();
        let t6 = engine.clock().tick(105);
        let a6 = Assertion::builder(aid("A6"), k_title, AssertionOp::Assert, t6, user4)
            .bind(r_subject, Atom::reference(doc9))
            .bind(r_value, Atom::utf8("Q4 Architecture (Revised)"))
            .supersede(aid("A1"))
            .build()
            .unwrap();
        engine.append(f_draft, a6).unwrap();
    }

    // Reopen over mixed sealed segment 1 + unsealed WAL records (a5, fork, a6).
    let mut engine = AxiomEngine::open(vfs, config).unwrap();
    register_walkthrough_schema(&mut engine);
    assert_eq!(engine.segment_count(), 1);
    assert_eq!(engine.unsealed_count(), 2);

    let doc_main = engine.project_document(main, doc9).unwrap();
    assert_eq!(
        doc_main.fields.get(&(k_title, r_value)).unwrap(),
        &vec![Atom::utf8("Q4 Architecture")]
    );
    assert_eq!(
        doc_main.fields.get(&(k_status, r_value)).unwrap(),
        &vec![Atom::utf8("published")]
    );

    let doc_draft = engine.project_document(f_draft, doc9).unwrap();
    assert_eq!(
        doc_draft.fields.get(&(k_title, r_value)).unwrap(),
        &vec![Atom::utf8("Q4 Architecture (Revised)")]
    );

    let children = engine
        .project_hypergraph(main, r_parent, &Atom::reference(folder2))
        .unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].aid, aid("A3"));

    let by_kind = engine
        .project_by_kind_role(main, k_review, r_target, &Atom::reference(doc9))
        .unwrap();
    assert_eq!(by_kind.len(), 1);
    assert_eq!(by_kind[0].aid, aid("A4"));

    let lineage: BTreeSet<AssertionId> = engine
        .trace_lineage(main, aid("A5"))
        .unwrap()
        .into_iter()
        .map(|a| a.aid)
        .collect();
    assert_eq!(
        lineage,
        [aid("A5"), aid("A4"), aid("A1"), aid("A2")]
            .into_iter()
            .collect()
    );

    let impact: BTreeSet<AssertionId> = engine
        .trace_impact(main, aid("A1"))
        .unwrap()
        .into_iter()
        .map(|a| a.aid)
        .collect();
    assert_eq!(
        impact,
        [aid("A1"), aid("A4"), aid("A5")].into_iter().collect()
    );

    let diff = engine.diff(main, f_draft).unwrap();
    assert_eq!(diff.added, vec![aid("A6")]);
    assert_eq!(diff.superseded, vec![aid("A1")]);

    let overlay = engine.overlay_active(main, f_draft).unwrap();
    assert!(overlay.iter().any(|a| a.aid == aid("A6")));
    assert!(overlay.iter().any(|a| a.aid == aid("A5")));
    assert!(!overlay.iter().any(|a| a.aid == aid("A1")));

    let timeline = engine.project_timeline(main, doc9).unwrap();
    assert!(
        !timeline
            .iter()
            .find(|e| e.assertion.aid == aid("A2"))
            .unwrap()
            .active_in_frame
    );
    assert!(
        timeline
            .iter()
            .find(|e| e.assertion.aid == aid("A5"))
            .unwrap()
            .active_in_frame
    );
    assert!(engine.verify_all_axioms().is_ok());
}

#[test]
fn bitemporal_retroactive_correction_survives_restart() {
    let vfs = MemVfs::new();
    let config = EngineConfig::new(id("db:bitemporal"));
    let emp = id("Emp#1");
    let hr = id("hr");
    let k_salary = kind("emp:salary");
    let r_subject = role("subject");
    let r_value = role("value");

    let f_day10 = FrameId::from_label("frame:day10");
    let f_now_v5 = FrameId::from_label("frame:now_v5");

    {
        let mut engine = AxiomEngine::open(vfs.clone(), config.clone()).unwrap();
        let main = engine.main_frame();
        let t1 = engine.clock().tick(10);
        let a1 = Assertion::builder(aid("sal1"), k_salary, AssertionOp::Assert, t1, hr)
            .bind(r_subject, Atom::reference(emp))
            .bind(r_value, Atom::int64(100_000))
            .valid_interval(ValidInterval::from(1).unwrap())
            .build()
            .unwrap();
        engine.append(main, a1).unwrap();
        engine.pin(main, f_day10, None, Some(5)).unwrap();

        let t2 = engine.clock().tick(20);
        let a2 = Assertion::builder(aid("sal2"), k_salary, AssertionOp::Assert, t2, hr)
            .bind(r_subject, Atom::reference(emp))
            .bind(r_value, Atom::int64(120_000))
            .supersede(aid("sal1"))
            .valid_interval(ValidInterval::new(1, 10).unwrap())
            .build()
            .unwrap();
        engine.append(main, a2).unwrap();
        engine.pin(main, f_now_v5, None, Some(5)).unwrap();
        engine.seal_segment().unwrap();
    }

    let mut engine = AxiomEngine::open(vfs, config).unwrap();
    let old = engine.project_document(f_day10, emp).unwrap();
    assert_eq!(
        old.fields.get(&(k_salary, r_value)).unwrap(),
        &vec![Atom::int64(100_000)]
    );
    let corrected = engine.project_document(f_now_v5, emp).unwrap();
    assert_eq!(
        corrected.fields.get(&(k_salary, r_value)).unwrap(),
        &vec![Atom::int64(120_000)]
    );

    let t3 = engine.clock().tick(30);
    let bad = Assertion::builder(aid("sal3"), k_salary, AssertionOp::Assert, t3, hr)
        .bind(r_subject, Atom::reference(emp))
        .bind(r_value, Atom::int64(150_000))
        .build()
        .unwrap();
    assert!(matches!(
        engine.append(f_day10, bad),
        Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(_)))
    ));
}

#[test]
fn merge_policies_durable_across_crash_and_reopen() {
    let u1 = id("User#1");
    let actor = id("sys");
    let r_subject = role("subject");
    let r_value = role("value");
    let k_score = kind("game:score");
    let k_email = kind("user:email");

    // 1. Strict rejects and leaves disk/RAM untouched.
    {
        let vfs = MemVfs::new();
        let config = EngineConfig::new(id("db:strict"));
        let mut engine = AxiomEngine::open(vfs.clone(), config.clone()).unwrap();
        let main = engine.main_frame();
        let t0 = engine.clock().tick(1);
        engine
            .append(
                main,
                Assertion::builder(aid("e0"), k_email, AssertionOp::Assert, t0, actor)
                    .bind(r_subject, Atom::reference(u1))
                    .bind(r_value, Atom::utf8("base@x.com"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        let b = engine.fork(main, FrameId::from_label("f:b")).unwrap();
        let t1 = engine.clock().tick(2);
        engine
            .append(
                main,
                Assertion::builder(aid("e1"), k_email, AssertionOp::Assert, t1, actor)
                    .bind(r_subject, Atom::reference(u1))
                    .bind(r_value, Atom::utf8("main@x.com"))
                    .supersede(aid("e0"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        let t2 = engine.clock().tick(3);
        engine
            .append(
                b,
                Assertion::builder(aid("e2"), k_email, AssertionOp::Assert, t2, actor)
                    .bind(r_subject, Atom::reference(u1))
                    .bind(r_value, Atom::utf8("branch@x.com"))
                    .supersede(aid("e0"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        assert!(matches!(
            engine.merge(main, b, actor),
            Err(EngineError::Core(AxiomError::StrictSlotConflict { .. }))
        ));
        drop(engine);
        let reopened = AxiomEngine::open(vfs, config).unwrap();
        assert!(reopened.is_active(main, aid("e1")).unwrap());
        assert!(!reopened.reachable_ids(main).unwrap().contains(&aid("e2")));
    }

    // 2. Lattice(MaxInt) persists across WAL replay + segment seal.
    {
        let vfs = MemVfs::new();
        let config = EngineConfig::new(id("db:lattice"));
        let p_lat = PolicyId::from_label("policy:lattice");
        let main;
        {
            let mut engine = AxiomEngine::open(vfs.clone(), config.clone()).unwrap();
            main = engine.main_frame();
            engine.define_policy(p_lat, ResolutionPolicy::Strict);
            engine.set_kind_policy(p_lat, k_score, ResolutionPolicy::Lattice(LatticeOp::MaxInt));
            engine.set_frame_policy(main, p_lat).unwrap();

            let t0 = engine.clock().tick(1);
            engine
                .append(
                    main,
                    Assertion::builder(aid("s0"), k_score, AssertionOp::Assert, t0, actor)
                        .bind(r_subject, Atom::reference(u1))
                        .bind(r_value, Atom::int64(10))
                        .build()
                        .unwrap(),
                )
                .unwrap();
            let b = engine.fork(main, FrameId::from_label("f:lat")).unwrap();
            let t1 = engine.clock().tick(2);
            engine
                .append(
                    main,
                    Assertion::builder(aid("s1"), k_score, AssertionOp::Assert, t1, actor)
                        .bind(r_subject, Atom::reference(u1))
                        .bind(r_value, Atom::int64(42))
                        .supersede(aid("s0"))
                        .build()
                        .unwrap(),
                )
                .unwrap();
            let t2 = engine.clock().tick(3);
            engine
                .append(
                    b,
                    Assertion::builder(aid("s2"), k_score, AssertionOp::Assert, t2, actor)
                        .bind(r_subject, Atom::reference(u1))
                        .bind(r_value, Atom::int64(99))
                        .supersede(aid("s0"))
                        .build()
                        .unwrap(),
                )
                .unwrap();

            let report = engine.merge(main, b, actor).unwrap();
            assert_eq!(report.resolution_assertions.len(), 1);
            // Crash right after durable WAL merge — reopen must replay FrameMerge!
            vfs.simulate_crash();
        }

        let reopened = AxiomEngine::open(vfs, config).unwrap();
        let doc = reopened.project_document(main, u1).unwrap();
        assert_eq!(
            doc.fields.get(&(k_score, r_value)).unwrap(),
            &vec![Atom::Lit(Literal::Int64(99))]
        );
        assert!(reopened.verify_all_axioms().is_ok());
    }

    // 3. LWW & Coexist durable replay.
    {
        let vfs = MemVfs::new();
        let config = EngineConfig::new(id("db:lww-coexist"));
        let p_lww = PolicyId::from_label("policy:lww");
        let main;
        {
            let mut engine = AxiomEngine::open(vfs.clone(), config.clone()).unwrap();
            main = engine.main_frame();
            engine.define_policy(p_lww, ResolutionPolicy::LastWriteWins);
            engine.set_kind_policy(p_lww, k_email, ResolutionPolicy::Coexist);
            engine.set_frame_policy(main, p_lww).unwrap();

            let t0 = engine.clock().tick(1);
            engine
                .append(
                    main,
                    Assertion::builder(aid("x0"), k_email, AssertionOp::Assert, t0, actor)
                        .bind(r_subject, Atom::reference(u1))
                        .bind(r_value, Atom::utf8("init@x.com"))
                        .build()
                        .unwrap(),
                )
                .unwrap();
            let b = engine.fork(main, FrameId::from_label("f:co")).unwrap();
            let t1 = engine.clock().tick(2);
            engine
                .append(
                    main,
                    Assertion::builder(aid("x1"), k_email, AssertionOp::Assert, t1, actor)
                        .bind(r_subject, Atom::reference(u1))
                        .bind(r_value, Atom::utf8("a@x.com"))
                        .supersede(aid("x0"))
                        .build()
                        .unwrap(),
                )
                .unwrap();
            let t2 = engine.clock().tick(3);
            engine
                .append(
                    b,
                    Assertion::builder(aid("x2"), k_email, AssertionOp::Assert, t2, actor)
                        .bind(r_subject, Atom::reference(u1))
                        .bind(r_value, Atom::utf8("b@x.com"))
                        .supersede(aid("x0"))
                        .build()
                        .unwrap(),
                )
                .unwrap();
            let rep = engine.merge(main, b, actor).unwrap();
            assert_eq!(rep.coexisting_conflicts.len(), 1);
            engine.seal_segment().unwrap();
        }
        let mut reopened = AxiomEngine::open(vfs, config).unwrap();
        reopened.define_policy(p_lww, ResolutionPolicy::LastWriteWins);
        reopened.set_kind_policy(p_lww, k_email, ResolutionPolicy::Coexist);
        let doc = reopened.project_document(main, u1).unwrap();
        assert_eq!(doc.fields.get(&(k_email, r_value)).unwrap().len(), 2);
        assert!(reopened.verify_all_axioms().is_ok());
    }
}

#[test]
fn auto_seal_and_real_os_vfs_roundtrip() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("axiom-engine-test-{nonce}"));
    let config = EngineConfig::new(id("db:os-engine")).with_auto_seal_threshold(16);
    let r_subject = role("subject");
    let r_value = role("value");
    let k_note = kind("note:body");
    let actor = id("actor:1");

    {
        let mut engine = AxiomEngine::open_path(&dir, config.clone()).unwrap();
        let main = engine.main_frame();
        for i in 0..50u128 {
            let t = engine.clock().tick(1000 + i as u64);
            let a = Assertion::builder(
                AssertionId::from_u128(i + 1),
                k_note,
                AssertionOp::Assert,
                t,
                actor,
            )
            .bind(r_subject, Atom::reference(Identity::from_u128(i + 100)))
            .bind(r_value, Atom::utf8(format!("note-{i}")))
            .build()
            .unwrap();
            engine.append(main, a).unwrap();
        }
        assert!(engine.segment_count() >= 3);
    }

    let engine = AxiomEngine::open_path(&dir, config).unwrap();
    let main = engine.main_frame();
    assert!(engine.segment_count() >= 3);
    let doc = engine
        .project_document(main, Identity::from_u128(149))
        .unwrap();
    assert_eq!(
        doc.fields.get(&(k_note, r_value)).unwrap(),
        &vec![Atom::utf8("note-49")]
    );
    assert!(engine.verify_all_axioms().is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oracle_equivalence_against_memory_fabric() {
    let vfs = MemVfs::new();
    let config = EngineConfig::new(id("db:oracle")).with_auto_seal_threshold(4);
    let mut engine = AxiomEngine::open(vfs.clone(), config.clone()).unwrap();
    let mut oracle = MemoryFabric::new();
    let mut clock = HlcClock::new(1);

    let main = oracle.main_frame();
    let f1 = FrameId::from_label("f:1");
    let r_subject = role("subject");
    let r_value = role("value");
    let k_val = kind("item:val");
    let actor = id("actor:oracle");

    let e1 = id("Item#1");
    let e2 = id("Item#2");

    let ops = [
        (main, aid("o1"), e1, Atom::int64(10), vec![], vec![]),
        (main, aid("o2"), e2, Atom::int64(20), vec![], vec![]),
        (
            main,
            aid("o3"),
            e1,
            Atom::int64(15),
            vec![aid("o1")],
            vec![aid("o1")],
        ),
    ];

    for (frame, a_id, entity, val, sups, causes) in ops {
        let t = clock.tick(50);
        let a = Assertion::builder(a_id, k_val, AssertionOp::Assert, t, actor)
            .bind(r_subject, Atom::reference(entity))
            .bind(r_value, val)
            .supersedes(sups)
            .causes(causes)
            .build()
            .unwrap();
        oracle.append(frame, a.clone()).unwrap();
        engine.append(frame, a).unwrap();
    }

    oracle.fork(main, f1).unwrap();
    engine.fork(main, f1).unwrap();

    // Mutate fork and main independently, triggering auto-seal mid-sequence.
    let a4 = Assertion::builder(aid("o4"), k_val, AssertionOp::Assert, clock.tick(60), actor)
        .bind(r_subject, Atom::reference(e1))
        .bind(r_value, Atom::int64(100))
        .supersede(aid("o3"))
        .build()
        .unwrap();
    let a5 = Assertion::builder(aid("o5"), k_val, AssertionOp::Assert, clock.tick(61), actor)
        .bind(r_subject, Atom::reference(e2))
        .bind(r_value, Atom::int64(200))
        .supersede(aid("o2"))
        .build()
        .unwrap();
    oracle.append(f1, a4.clone()).unwrap();
    engine.append(f1, a4).unwrap();
    oracle.append(main, a5.clone()).unwrap();
    engine.append(main, a5).unwrap();

    // Reopen durable engine from scratch before comparing every projection against oracle.
    drop(engine);
    let engine = AxiomEngine::open(vfs, config).unwrap();

    for frame in [main, f1] {
        for entity in [e1, e2] {
            assert_eq!(
                engine.project_document(frame, entity).unwrap().fields,
                oracle.project_document(frame, entity).unwrap().fields
            );
            assert_eq!(
                engine.project_timeline(frame, entity).unwrap(),
                oracle.project_timeline(frame, entity).unwrap()
            );
        }
    }
    assert_eq!(
        engine.diff(main, f1).unwrap(),
        oracle.diff(main, f1).unwrap()
    );
    assert!(engine.verify_all_axioms().is_ok());
    assert!(oracle.verify_all_axioms().is_ok());
}

#[test]
fn ephemeral_frame_gc_reclaims_dead_branches_and_preserves_pinned_lineage() {
    let vfs = MemVfs::new();
    let config = EngineConfig::new(id("db:gc-axiom10")).with_cache_budget_bytes(1024 * 1024);
    let actor = id("actor:gc");
    let k_val = kind("gc:val");
    let r_subject = role("subject");
    let r_value = role("value");
    let e_main = id("Main#1");
    let e_pin = id("Pin#1");

    let f_ephemeral = FrameId::from_label("frame:ephemeral");
    let f_pinned = FrameId::from_label("frame:pinned");
    let main;

    {
        let mut engine = AxiomEngine::open(vfs.clone(), config.clone()).unwrap();
        main = engine.main_frame();

        // Base assertion on Main (survives forever).
        let t1 = engine.clock().tick(10);
        let a1 = Assertion::builder(aid("m1"), k_val, AssertionOp::Assert, t1, actor)
            .bind(r_subject, Atom::reference(e_main))
            .bind(r_value, Atom::utf8("keep-v1"))
            .build()
            .unwrap();
        engine.append(main, a1).unwrap();

        // Fork ephemeral branch and write 10 assertions unique to it.
        engine.fork(main, f_ephemeral).unwrap();
        for i in 0..10u128 {
            let t = engine.clock().tick(20 + i as u64);
            let a = Assertion::builder(
                AssertionId::from_u128(1000 + i),
                k_val,
                AssertionOp::Assert,
                t,
                actor,
            )
            .bind(r_subject, Atom::reference(Identity::from_u128(2000 + i)))
            .bind(r_value, Atom::utf8(format!("discard-{i}")))
            .build()
            .unwrap();
            engine.append(f_ephemeral, a).unwrap();
        }

        // Write a value on Main, pin it, then supersede it on Main.
        let t_pin = engine.clock().tick(50);
        let p1 = Assertion::builder(aid("p1"), k_val, AssertionOp::Assert, t_pin, actor)
            .bind(r_subject, Atom::reference(e_pin))
            .bind(r_value, Atom::utf8("historical-pinned"))
            .build()
            .unwrap();
        engine.append(main, p1).unwrap();
        engine.pin(main, f_pinned, None, None).unwrap();

        let t_pin2 = engine.clock().tick(51);
        let p2 = Assertion::builder(aid("p2"), k_val, AssertionOp::Assert, t_pin2, actor)
            .bind(r_subject, Atom::reference(e_pin))
            .bind(r_value, Atom::utf8("current-main"))
            .supersede(aid("p1"))
            .build()
            .unwrap();
        engine.append(main, p2).unwrap();

        engine.seal_segment().unwrap();

        // Main and pinned frames cannot be dropped.
        assert!(matches!(
            engine.drop_frame(main),
            Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(_)))
        ));
        assert!(matches!(
            engine.drop_frame(f_pinned),
            Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(_)))
        ));

        // Drop ephemeral branch and run Axiom 10 GC compaction.
        engine.drop_frame(f_ephemeral).unwrap();
        let report = engine.gc_compact().unwrap();
        assert_eq!(report.reclaimed_assertions, 10);
        assert_eq!(report.retained_assertions, 3); // m1, p1 (pinned!), p2
        assert_eq!(report.removed_segments, 1);
        assert!(report.new_segment_id.is_some());

        let strata = engine.dual_strata_stats();
        assert_eq!(strata.total_assertions, 3);
        assert_eq!(strata.live_frames, 2);
        assert_eq!(strata.pinned_frames, 1);
        assert!(engine.cache_stats().budget_bytes == 1024 * 1024);
    }

    // Reopen after GC: dropped frame stays gone, Main & pinned historical lineage intact!
    let reopened = AxiomEngine::open(vfs, config).unwrap();
    assert!(reopened.get_frame(f_ephemeral).is_none());
    assert_eq!(
        reopened
            .project_document(f_pinned, e_pin)
            .unwrap()
            .fields
            .get(&(k_val, r_value))
            .unwrap(),
        &vec![Atom::utf8("historical-pinned")]
    );
    assert_eq!(
        reopened
            .project_document(main, e_pin)
            .unwrap()
            .fields
            .get(&(k_val, r_value))
            .unwrap(),
        &vec![Atom::utf8("current-main")]
    );
    assert!(
        reopened
            .get_assertion(AssertionId::from_u128(1000))
            .is_none()
    );
    assert!(reopened.verify_all_axioms().is_ok());
}
