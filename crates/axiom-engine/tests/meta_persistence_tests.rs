use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, HlcClock, Identity, KindId, LatticeOp,
    MemoryFabric, PolicyId, ResolutionPolicy, RoleId, SlotKeySpec,
};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::{MemVfs, Vfs, WAL_FILENAME};

fn id(label: &str) -> Identity {
    Identity::from_label(label)
}
fn aid(label: &str) -> AssertionId {
    AssertionId::from_label(label)
}
fn kind(label: &str) -> KindId {
    KindId::from_label(label)
}
fn role(label: &str) -> RoleId {
    RoleId::from_label(label)
}

#[test]
fn frame_fork_wal_is_compact_and_chronological_replay_preserves_cuts() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m32-fork"));
    let actor = id("actor:tester");
    let k_val = kind("kv:val");
    let r_subject = role("subject");
    let r_value = role("value");
    let f1 = FrameId::from_label("frame:f1");
    let main;
    let wal_after_fork;

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        main = engine.main_frame();

        // Write 50 assertions to Main so tip set is substantial.
        let mut batch = Vec::new();
        for i in 0..50u128 {
            let ts = engine.clock().tick(10 + i as u64);
            batch.push(
                Assertion::builder(
                    AssertionId::from_u128(100 + i),
                    k_val,
                    AssertionOp::Assert,
                    ts,
                    actor,
                )
                .bind(r_subject, Atom::reference(Identity::from_u128(500 + i)))
                .bind(r_value, Atom::int64(i as i64))
                .build()
                .unwrap(),
            );
        }
        engine.append_batch(main, &batch).unwrap();
        let wal_before = vfs.read_all(WAL_FILENAME).unwrap().len();

        // Fork f1 (must emit a compact ~50B FrameFork record, NOT 50 * 16B tips).
        engine.fork(main, f1).unwrap();
        wal_after_fork = vfs.read_all(WAL_FILENAME).unwrap().len();
        assert!(
            wal_after_fork - wal_before <= 80,
            "expected compact FrameFork WAL record, grew by {} bytes",
            wal_after_fork - wal_before
        );

        // Mutate Main AFTER fork (must NOT leak into f1 after reopen).
        let t_main = engine.clock().tick(200);
        engine
            .append(
                main,
                Assertion::builder(
                    aid("after-fork-main"),
                    k_val,
                    AssertionOp::Assert,
                    t_main,
                    actor,
                )
                .bind(r_subject, Atom::reference(id("E:main-only")))
                .bind(r_value, Atom::utf8("main-post-fork"))
                .build()
                .unwrap(),
            )
            .unwrap();

        // Mutate f1 AFTER fork (must NOT leak into Main after reopen).
        let t_f1 = engine.clock().tick(201);
        engine
            .append(
                f1,
                Assertion::builder(
                    aid("after-fork-f1"),
                    k_val,
                    AssertionOp::Assert,
                    t_f1,
                    actor,
                )
                .bind(r_subject, Atom::reference(id("E:f1-only")))
                .bind(r_value, Atom::utf8("f1-post-fork"))
                .build()
                .unwrap(),
            )
            .unwrap();
    }

    // Reopen strictly from WAL chronological replay.
    let reopened = AxiomEngine::open(vfs, cfg).unwrap();
    assert!(reopened.is_active(main, aid("after-fork-main")).unwrap());
    assert!(!reopened.is_active(f1, aid("after-fork-main")).unwrap());
    assert!(reopened.is_active(f1, aid("after-fork-f1")).unwrap());
    assert!(!reopened.is_active(main, aid("after-fork-f1")).unwrap());
    assert!(reopened.is_active(f1, AssertionId::from_u128(100)).unwrap());
    assert!(reopened.verify_all_axioms().is_ok());
}

#[test]
fn fork_batch_creates_multiple_frames_atomically_across_reopen() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m32-fork-batch"));
    let fids: Vec<FrameId> = (0..10)
        .map(|i| FrameId::from_label(&format!("batch:fork:{i}")))
        .collect();
    let main;
    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        main = engine.main_frame();
        let ts = engine.clock().tick(10);
        engine
            .append(
                main,
                Assertion::builder(aid("seed"), kind("k:v"), AssertionOp::Assert, ts, id("a"))
                    .bind(role("subject"), Atom::reference(id("e:1")))
                    .bind(role("value"), Atom::utf8("hello"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        engine.fork_batch(main, &fids).unwrap();
    }
    let reopened = AxiomEngine::open(vfs, cfg).unwrap();
    for fid in fids {
        assert!(reopened.get_frame(fid).is_some());
        assert!(reopened.is_active(fid, aid("seed")).unwrap());
    }
    assert!(reopened.verify_all_axioms().is_ok());
}

#[test]
fn homoiconic_meta_assertions_survive_seal_and_reopen_without_reregistration() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m32-meta"));
    let actor = id("actor:meta");
    let r_parent = role("parent");
    let r_child = role("child");
    let r_subject = role("subject");
    let r_value = role("value");
    let k_edge = kind("edge:rel");
    let k_email = kind("user:email");
    let k_score = kind("user:score");
    let p_app = PolicyId::from_label("policy:app");
    let f_work = FrameId::from_label("frame:work");

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        let main = engine.main_frame();
        engine.fork(main, f_work).unwrap();

        engine
            .persist_slot_key(k_edge, SlotKeySpec::roles([r_parent, r_child]))
            .unwrap();
        engine
            .persist_policy(p_app, ResolutionPolicy::Strict)
            .unwrap();
        // Initially Coexist, then supersede with LastWriteWins.
        engine
            .persist_kind_policy(p_app, k_email, ResolutionPolicy::Coexist)
            .unwrap();
        engine
            .persist_kind_policy(p_app, k_email, ResolutionPolicy::LastWriteWins)
            .unwrap();
        engine
            .persist_kind_policy(p_app, k_score, ResolutionPolicy::Lattice(LatticeOp::SumInt))
            .unwrap();
        engine.persist_frame_policy(main, p_app).unwrap();
        engine.persist_frame_policy(f_work, p_app).unwrap();

        // Add two concurrent edges sharing r_parent but different r_child (only legal with persisted slot key!).
        let t1 = engine.clock().tick(50);
        let t2 = engine.clock().tick(51);
        engine
            .append(
                main,
                Assertion::builder(aid("edge-1"), k_edge, AssertionOp::Assert, t1, actor)
                    .bind(r_parent, Atom::reference(id("p1")))
                    .bind(r_child, Atom::reference(id("c1")))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        engine
            .append(
                main,
                Assertion::builder(aid("edge-2"), k_edge, AssertionOp::Assert, t2, actor)
                    .bind(r_parent, Atom::reference(id("p1")))
                    .bind(r_child, Atom::reference(id("c2")))
                    .build()
                    .unwrap(),
            )
            .unwrap();

        // Divergent email claims on Main vs f_work (must resolve via LWW after reopen!).
        let t3 = engine.clock().tick(60);
        let t4 = engine.clock().tick(65);
        engine
            .append(
                main,
                Assertion::builder(aid("em-main"), k_email, AssertionOp::Assert, t3, actor)
                    .bind(r_subject, Atom::reference(id("u1")))
                    .bind(r_value, Atom::utf8("old@axiom.dev"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        engine
            .append(
                f_work,
                Assertion::builder(aid("em-work"), k_email, AssertionOp::Assert, t4, actor)
                    .bind(r_subject, Atom::reference(id("u1")))
                    .bind(r_value, Atom::utf8("new@axiom.dev"))
                    .build()
                    .unwrap(),
            )
            .unwrap();

        engine.seal_segment().unwrap();
    }

    // Reopen with ZERO manual schema or policy registration!
    let mut reopened = AxiomEngine::open(vfs, cfg).unwrap();
    let main = reopened.main_frame();
    assert_eq!(reopened.get_frame(main).unwrap().policy, p_app);
    assert_eq!(reopened.get_frame(f_work).unwrap().policy, p_app);
    assert!(reopened.verify_all_axioms().is_ok());

    let report = reopened.merge(main, f_work, id("merger")).unwrap();
    assert_eq!(report.resolution_assertions.len(), 1);
    assert!(report.coexisting_conflicts.is_empty());
    let doc = reopened.project_document(main, id("u1")).unwrap();
    assert_eq!(
        doc.fields.get(&(k_email, r_value)).unwrap(),
        &vec![Atom::utf8("new@axiom.dev")]
    );
}

#[test]
fn content_addressed_merge_ids_match_memory_fabric_exactly() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m32-merge-id"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let mut oracle = MemoryFabric::new();
    let main = engine.main_frame();
    let branch = FrameId::from_label("branch:b1");
    let p_lww = PolicyId::from_label("policy:lww");
    let k_name = kind("doc:name");
    let r_subject = role("subject");
    let r_value = role("value");
    let actor = id("actor:1");

    engine.define_policy(p_lww, ResolutionPolicy::LastWriteWins);
    engine.set_frame_policy(main, p_lww).unwrap();
    oracle
        .policies
        .define(p_lww, ResolutionPolicy::LastWriteWins);
    oracle.set_frame_policy(main, p_lww).unwrap();

    engine.fork(main, branch).unwrap();
    oracle.fork(main, branch).unwrap();

    let mut clk = HlcClock::new(1);
    let a_main = Assertion::builder(aid("m"), k_name, AssertionOp::Assert, clk.tick(10), actor)
        .bind(r_subject, Atom::reference(id("e1")))
        .bind(r_value, Atom::utf8("alpha"))
        .build()
        .unwrap();
    let a_branch = Assertion::builder(aid("b"), k_name, AssertionOp::Assert, clk.tick(20), actor)
        .bind(r_subject, Atom::reference(id("e1")))
        .bind(r_value, Atom::utf8("beta"))
        .build()
        .unwrap();

    engine.append(main, a_main.clone()).unwrap();
    engine.append(branch, a_branch.clone()).unwrap();
    oracle.append(main, a_main).unwrap();
    oracle.append(branch, a_branch).unwrap();

    let e_report = engine.merge(main, branch, actor).unwrap();
    let o_report = oracle.merge(main, branch, actor, &mut clk).unwrap();

    assert_eq!(e_report.resolution_assertions.len(), 1);
    assert_eq!(
        e_report.resolution_assertions,
        o_report.resolution_assertions
    );
    assert_eq!(
        e_report.resolution_assertions[0],
        AssertionId::for_merge_resolution(main, k_name, &[aid("m"), aid("b")])
    );
}
