use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, AxiomError, FrameId, FrameStack, Identity, KindId,
    LatticeOp, PlannedResolution, PolicyId, ResolutionPolicy, RoleId, ValidInterval,
    VisibilityScope,
};
use axiom_engine::{AxiomEngine, EngineConfig, EngineError};
use axiom_storage::MemVfs;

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
fn multi_layer_frame_stack_and_indexed_projections_respect_precedence() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m33-stack"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();

    let prod = engine.main_frame();
    let tenant = FrameId::from_label("frame:tenant");
    let draft = FrameId::from_label("frame:draft");
    let tx = FrameId::from_label("frame:tx");

    let r_sub = role("subject");
    let r_val = role("value");
    let k_theme = kind("cfg:theme");
    let k_region = kind("cfg:region");
    let k_flag = kind("cfg:flag");
    let k_temp = kind("cfg:temp");
    let e_app = id("App#1");
    let actor = id("actor:ops");

    let ts = engine.clock().tick(10);
    engine
        .append(
            prod,
            Assertion::builder(aid("p-theme"), k_theme, AssertionOp::Assert, ts, actor)
                .bind(r_sub, Atom::reference(e_app))
                .bind(r_val, Atom::utf8("light"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let ts = engine.clock().tick(11);
    engine
        .append(
            prod,
            Assertion::builder(aid("p-region"), k_region, AssertionOp::Assert, ts, actor)
                .bind(r_sub, Atom::reference(e_app))
                .bind(r_val, Atom::utf8("us-east"))
                .build()
                .unwrap(),
        )
        .unwrap();

    engine.fork(prod, tenant).unwrap();
    engine.fork(prod, draft).unwrap();
    engine.fork(prod, tx).unwrap();

    let ts = engine.clock().tick(20);
    engine
        .append(
            tenant,
            Assertion::builder(aid("t-theme"), k_theme, AssertionOp::Assert, ts, actor)
                .bind(r_sub, Atom::reference(e_app))
                .bind(r_val, Atom::utf8("dark"))
                .supersede(aid("p-theme"))
                .build()
                .unwrap(),
        )
        .unwrap();

    let ts = engine.clock().tick(30);
    engine
        .append(
            draft,
            Assertion::builder(aid("d-flag"), k_flag, AssertionOp::Assert, ts, actor)
                .bind(r_sub, Atom::reference(e_app))
                .bind(r_val, Atom::bool(true))
                .build()
                .unwrap(),
        )
        .unwrap();

    // Also test a top-layer override of a slot ALSO overridden by tenant (no supersede edge to tenant!).
    let ts = engine.clock().tick(40);
    engine
        .append(
            tx,
            Assertion::builder(aid("x-theme"), k_theme, AssertionOp::Assert, ts, actor)
                .bind(r_sub, Atom::reference(e_app))
                .bind(r_val, Atom::utf8("solarized"))
                .supersede(aid("p-theme"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let ts = engine.clock().tick(41);
    engine
        .append(
            tx,
            Assertion::builder(aid("x-temp"), k_temp, AssertionOp::Assert, ts, actor)
                .bind(r_sub, Atom::reference(e_app))
                .bind(r_val, Atom::int64(7))
                .build()
                .unwrap(),
        )
        .unwrap();

    let stack = FrameStack::new(prod).push(tenant).push(draft).push(tx);
    let doc = engine.project_stack_document(&stack, e_app, None).unwrap();
    assert_eq!(
        doc.fields.get(&(k_theme, r_val)).unwrap(),
        &vec![Atom::utf8("solarized")]
    );
    assert_eq!(
        doc.fields.get(&(k_region, r_val)).unwrap(),
        &vec![Atom::utf8("us-east")]
    );
    assert_eq!(
        doc.fields.get(&(k_flag, r_val)).unwrap(),
        &vec![Atom::bool(true)]
    );
    assert_eq!(
        doc.fields.get(&(k_temp, r_val)).unwrap(),
        &vec![Atom::int64(7)]
    );

    let hg = engine
        .project_stack_hypergraph(&stack, r_sub, &Atom::reference(e_app), None)
        .unwrap();
    assert_eq!(hg.len(), 4);
    assert_eq!(
        engine.stack_active_assertions(&stack, None).unwrap().len(),
        4
    );
}

#[test]
fn visibility_scope_filters_provenance_kinds_valid_window_and_meta() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m33-scope"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let main = engine.main_frame();
    let alice = id("actor:alice");
    let bob = id("actor:bob");
    let k_pub = kind("doc:public");
    let k_priv = kind("doc:private");
    let r_sub = role("subject");
    let r_val = role("value");
    let entity = id("E#1");

    // Store a homoiconic meta-assertion too.
    engine
        .persist_policy(PolicyId::from_label("p:test"), ResolutionPolicy::Strict)
        .unwrap();

    let t1 = engine.clock().tick(10);
    engine
        .append(
            main,
            Assertion::builder(aid("a1"), k_pub, AssertionOp::Assert, t1, alice)
                .bind(r_sub, Atom::reference(entity))
                .bind(r_val, Atom::utf8("alice-pub"))
                .valid_interval(ValidInterval::new(100, 200).unwrap())
                .build()
                .unwrap(),
        )
        .unwrap();
    let t2 = engine.clock().tick(11);
    engine
        .append(
            main,
            Assertion::builder(aid("a2"), k_priv, AssertionOp::Assert, t2, bob)
                .bind(r_sub, Atom::reference(entity))
                .bind(r_val, Atom::utf8("bob-priv"))
                .valid_interval(ValidInterval::new(300, 400).unwrap())
                .build()
                .unwrap(),
        )
        .unwrap();

    let scope = VisibilityScope::new()
        .allow_provenance(alice)
        .deny_kind(k_priv)
        .with_valid_window(ValidInterval::new(150, 250).unwrap())
        .excluding_meta();

    let doc = engine
        .project_document_scoped(main, entity, &scope)
        .unwrap();
    assert_eq!(doc.active_assertions, vec![aid("a1")]);

    let hg = engine
        .project_hypergraph_scoped(main, r_sub, &Atom::reference(entity), &scope)
        .unwrap();
    assert_eq!(hg.len(), 1);
    assert_eq!(hg[0].aid, aid("a1"));

    let stack_active = engine
        .stack_active_assertions(&FrameStack::new(main), Some(&scope))
        .unwrap();
    assert_eq!(stack_active.len(), 1);
    assert_eq!(stack_active[0].aid, aid("a1"));
}

#[test]
fn inspect_merge_conflicts_predicts_all_policies_without_mutating() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m33-preview"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let main = engine.main_frame();
    let branch = FrameId::from_label("frame:b");
    let p_mix = PolicyId::from_label("p:mix");
    let k_strict = kind("k:strict");
    let k_lww = kind("k:lww");
    let k_coex = kind("k:coex");
    let k_lat = kind("k:lat");
    let r_sub = role("subject");
    let r_val = role("value");
    let e = id("Item#1");
    let actor = id("actor:1");

    engine.define_policy(p_mix, ResolutionPolicy::Strict);
    engine.set_kind_policy(p_mix, k_lww, ResolutionPolicy::LastWriteWins);
    engine.set_kind_policy(p_mix, k_coex, ResolutionPolicy::Coexist);
    engine.set_kind_policy(p_mix, k_lat, ResolutionPolicy::Lattice(LatticeOp::MaxInt));
    engine.set_frame_policy(main, p_mix).unwrap();
    engine.fork(main, branch).unwrap();

    for (k, m_id, b_id, mv, bv) in [
        (k_strict, "ms", "bs", Atom::utf8("a"), Atom::utf8("b")),
        (k_lww, "ml", "bl", Atom::utf8("old"), Atom::utf8("new")),
        (k_coex, "mc", "bc", Atom::utf8("x"), Atom::utf8("y")),
        (k_lat, "mt", "bt", Atom::int64(10), Atom::int64(25)),
    ] {
        let tm = engine.clock().tick(10);
        engine
            .append(
                main,
                Assertion::builder(aid(m_id), k, AssertionOp::Assert, tm, actor)
                    .bind(r_sub, Atom::reference(e))
                    .bind(r_val, mv)
                    .build()
                    .unwrap(),
            )
            .unwrap();
        let tb = engine.clock().tick(20);
        engine
            .append(
                branch,
                Assertion::builder(aid(b_id), k, AssertionOp::Assert, tb, actor)
                    .bind(r_sub, Atom::reference(e))
                    .bind(r_val, bv)
                    .build()
                    .unwrap(),
            )
            .unwrap();
    }

    let preview = engine.inspect_merge_conflicts(main, branch).unwrap();
    assert!(preview.has_strict_conflicts);
    assert_eq!(preview.would_import.len(), 4);
    assert_eq!(preview.resolutions.len(), 4);
    assert!(
        preview
            .resolutions
            .iter()
            .any(|r| matches!(r, PlannedResolution::StrictConflict(c) if c.kind == k_strict))
    );
    assert!(preview.resolutions.iter().any(
        |r| matches!(r, PlannedResolution::LastWriteWins { conflict, winner } if conflict.kind == k_lww && *winner == aid("bl"))
    ));
    assert!(
        preview
            .resolutions
            .iter()
            .any(|r| matches!(r, PlannedResolution::Coexist(c) if c.kind == k_coex))
    );
    assert!(preview.resolutions.iter().any(
        |r| matches!(r, PlannedResolution::Lattice { conflict, op } if conflict.kind == k_lat && *op == LatticeOp::MaxInt)
    ));
    // Verify zero mutation happened.
    assert!(!engine.is_active(main, aid("bs")).unwrap());
}

#[test]
fn rebase_succeeds_atomically_and_leaves_zero_state_on_strict_conflict() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m33-rebase"));
    let main;
    let branch = FrameId::from_label("frame:branch");
    let conflict_branch = FrameId::from_label("frame:conflict");
    let rebased = FrameId::from_label("frame:rebased");
    let failed_rebase = FrameId::from_label("frame:failed-rebase");
    let r_sub = role("subject");
    let r_val = role("value");
    let k_attr = kind("doc:attr");
    let actor = id("actor:dev");

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        main = engine.main_frame();
        let t0 = engine.clock().tick(10);
        engine
            .append(
                main,
                Assertion::builder(aid("base"), k_attr, AssertionOp::Assert, t0, actor)
                    .bind(r_sub, Atom::reference(id("E:base")))
                    .bind(r_val, Atom::utf8("v0"))
                    .build()
                    .unwrap(),
            )
            .unwrap();

        engine.fork(main, branch).unwrap();
        engine.fork(main, conflict_branch).unwrap();

        // Advance Main on E:main.
        let t1 = engine.clock().tick(20);
        engine
            .append(
                main,
                Assertion::builder(aid("main-adv"), k_attr, AssertionOp::Assert, t1, actor)
                    .bind(r_sub, Atom::reference(id("E:main")))
                    .bind(r_val, Atom::utf8("main-v1"))
                    .build()
                    .unwrap(),
            )
            .unwrap();

        // Two-step chained edit on branch targeting E:branch.
        let t2 = engine.clock().tick(21);
        engine
            .append(
                branch,
                Assertion::builder(aid("br-1"), k_attr, AssertionOp::Assert, t2, actor)
                    .bind(r_sub, Atom::reference(id("E:branch")))
                    .bind(r_val, Atom::utf8("b1"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        let t3 = engine.clock().tick(22);
        engine
            .append(
                branch,
                Assertion::builder(aid("br-2"), k_attr, AssertionOp::Assert, t3, actor)
                    .bind(r_sub, Atom::reference(id("E:branch")))
                    .bind(r_val, Atom::utf8("b2"))
                    .supersede(aid("br-1"))
                    .build()
                    .unwrap(),
            )
            .unwrap();

        let report = engine.rebase(branch, main, rebased, actor).unwrap();
        assert_eq!(report.replayed_count, 2);

        // Now trigger a strict conflict rebase targeting E:main!
        let t4 = engine.clock().tick(23);
        engine
            .append(
                conflict_branch,
                Assertion::builder(aid("cb-1"), k_attr, AssertionOp::Assert, t4, actor)
                    .bind(r_sub, Atom::reference(id("E:main")))
                    .bind(r_val, Atom::utf8("conflict"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        let err = engine
            .rebase(conflict_branch, main, failed_rebase, actor)
            .unwrap_err();
        assert!(matches!(
            err,
            EngineError::Core(AxiomError::StrictSlotConflict { .. })
        ));
        assert!(engine.get_frame(failed_rebase).is_none());
    }

    let reopened = AxiomEngine::open(vfs, cfg).unwrap();
    assert!(reopened.get_frame(failed_rebase).is_none());
    let doc_main = reopened.project_document(rebased, id("E:main")).unwrap();
    assert_eq!(
        doc_main.fields.get(&(k_attr, r_val)).unwrap(),
        &vec![Atom::utf8("main-v1")]
    );
    let doc_branch = reopened.project_document(rebased, id("E:branch")).unwrap();
    assert_eq!(
        doc_branch.fields.get(&(k_attr, r_val)).unwrap(),
        &vec![Atom::utf8("b2")]
    );
    assert!(reopened.verify_all_axioms().is_ok());
}

#[test]
fn cherry_pick_transplants_updates_and_preserves_axioms_across_reopen() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m33-cherry"));
    let r_sub = role("subject");
    let r_val = role("value");
    let k_attr = kind("doc:title");
    let actor = id("actor:cp");
    let main;
    let feat = FrameId::from_label("frame:feat");

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        main = engine.main_frame();
        let t0 = engine.clock().tick(10);
        engine
            .append(
                main,
                Assertion::builder(aid("t0"), k_attr, AssertionOp::Assert, t0, actor)
                    .bind(r_sub, Atom::reference(id("Doc#1")))
                    .bind(r_val, Atom::utf8("v0"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        engine.fork(main, feat).unwrap();
        let t1 = engine.clock().tick(15);
        engine
            .append(
                feat,
                Assertion::builder(aid("feat-update"), k_attr, AssertionOp::Assert, t1, actor)
                    .bind(r_sub, Atom::reference(id("Doc#1")))
                    .bind(r_val, Atom::utf8("v1-from-feat"))
                    .supersede(aid("t0"))
                    .build()
                    .unwrap(),
            )
            .unwrap();
        let t2 = engine.clock().tick(16);
        engine
            .append(
                feat,
                Assertion::builder(aid("feat-other"), k_attr, AssertionOp::Assert, t2, actor)
                    .bind(r_sub, Atom::reference(id("Doc#2")))
                    .bind(r_val, Atom::utf8("leave-on-feat"))
                    .build()
                    .unwrap(),
            )
            .unwrap();

        let report = engine
            .cherry_pick(main, &[aid("feat-update")], actor)
            .unwrap();
        assert_eq!(report.picked_map.len(), 1);
    }

    let reopened = AxiomEngine::open(vfs, cfg).unwrap();
    let doc1 = reopened.project_document(main, id("Doc#1")).unwrap();
    assert_eq!(
        doc1.fields.get(&(k_attr, r_val)).unwrap(),
        &vec![Atom::utf8("v1-from-feat")]
    );
    assert!(
        reopened
            .project_document(main, id("Doc#2"))
            .unwrap()
            .active_assertions
            .is_empty()
    );
    assert!(reopened.verify_all_axioms().is_ok());
}
