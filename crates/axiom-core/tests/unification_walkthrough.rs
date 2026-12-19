use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, AxiomError, FrameId, HlcClock, Identity, KindId,
    LatticeOp, Literal, MemoryFabric, PolicyId, ResolutionPolicy, RoleId, SlotKeySpec,
    ValidInterval,
};

fn role(name: &str) -> RoleId {
    RoleId::from_label(name)
}

fn kind(name: &str) -> KindId {
    KindId::from_label(name)
}

fn aid(name: &str) -> AssertionId {
    AssertionId::from_label(name)
}

fn id(name: &str) -> Identity {
    Identity::from_label(name)
}

#[test]
fn concrete_unification_walkthrough_from_spec() {
    let mut fabric = MemoryFabric::new();
    let mut clock = HlcClock::new(1);
    let main = fabric.main_frame();

    let r_subject = role("subject");
    let r_value = role("value");
    let r_parent = role("parent");
    let r_child = role("child");
    let r_order = role("order");
    let r_reviewer = role("reviewer");
    let r_target = role("target");
    let r_policy = role("policy");
    let r_verdict = role("verdict");

    let k_title = kind("attr:title");
    let k_status = kind("attr:status");
    let k_contains = kind("rel:contains");
    let k_review = kind("event:review");

    fabric
        .slots
        .register(k_contains, SlotKeySpec::roles([r_parent, r_child]));
    fabric
        .slots
        .register(k_review, SlotKeySpec::UniquePerAssertion);

    let doc9 = id("Doc#9");
    let folder2 = id("Folder#2");
    let user4 = id("User#4");
    let policy7 = id("Policy#7");

    // 1. Document / Entity Attributes
    let a1 = Assertion::builder(
        aid("A1"),
        k_title,
        AssertionOp::Assert,
        clock.tick(100),
        user4,
    )
    .bind(r_subject, Atom::reference(doc9))
    .bind(r_value, Atom::utf8("Q4 Architecture"))
    .build()
    .unwrap();
    let a2 = Assertion::builder(
        aid("A2"),
        k_status,
        AssertionOp::Assert,
        clock.tick(101),
        user4,
    )
    .bind(r_subject, Atom::reference(doc9))
    .bind(r_value, Atom::utf8("draft"))
    .build()
    .unwrap();
    fabric.append(main, a1).unwrap();
    fabric.append(main, a2).unwrap();

    // 2. Hierarchy / Tree
    let a3 = Assertion::builder(
        aid("A3"),
        k_contains,
        AssertionOp::Assert,
        clock.tick(102),
        user4,
    )
    .bind(r_parent, Atom::reference(folder2))
    .bind(r_child, Atom::reference(doc9))
    .bind(r_order, Atom::int64(1))
    .build()
    .unwrap();
    fabric.append(main, a3).unwrap();

    // 3. N-ary Hypergraph Event (causes: {A1, A2})
    let a4 = Assertion::builder(
        aid("A4"),
        k_review,
        AssertionOp::Assert,
        clock.tick(103),
        user4,
    )
    .bind(r_reviewer, Atom::reference(user4))
    .bind(r_target, Atom::reference(doc9))
    .bind(r_policy, Atom::reference(policy7))
    .bind(r_verdict, Atom::utf8("approved"))
    .causes([aid("A1"), aid("A2")])
    .build()
    .unwrap();
    fabric.append(main, a4).unwrap();

    // 4. State Transition (supersedes: {A2}, causes: {A4})
    let a5 = Assertion::builder(
        aid("A5"),
        k_status,
        AssertionOp::Assert,
        clock.tick(104),
        user4,
    )
    .bind(r_subject, Atom::reference(doc9))
    .bind(r_value, Atom::utf8("published"))
    .supersede(aid("A2"))
    .cause(aid("A4"))
    .build()
    .unwrap();
    fabric.append(main, a5).unwrap();

    // 5. Branch / Sandbox Experiment (O(1) fork)
    let f_draft = fabric
        .fork(main, FrameId::from_label("frame:draft"))
        .unwrap();
    let a6 = Assertion::builder(
        aid("A6"),
        k_title,
        AssertionOp::Assert,
        clock.tick(105),
        user4,
    )
    .bind(r_subject, Atom::reference(doc9))
    .bind(r_value, Atom::utf8("Q4 Architecture (Revised)"))
    .supersede(aid("A1"))
    .build()
    .unwrap();
    fabric.append(f_draft, a6).unwrap();

    // Projection 1: Document view of Doc#9 in Main
    let doc_main = fabric.project_document(main, doc9).unwrap();
    assert_eq!(
        doc_main.fields.get(&(k_title, r_value)).unwrap(),
        &vec![Atom::utf8("Q4 Architecture")]
    );
    assert_eq!(
        doc_main.fields.get(&(k_status, r_value)).unwrap(),
        &vec![Atom::utf8("published")]
    );

    // Projection 2: Document view of Doc#9 in F_draft (Axiom 4 isolation)
    let doc_draft = fabric.project_document(f_draft, doc9).unwrap();
    assert_eq!(
        doc_draft.fields.get(&(k_title, r_value)).unwrap(),
        &vec![Atom::utf8("Q4 Architecture (Revised)")]
    );
    assert_eq!(
        doc_draft.fields.get(&(k_status, r_value)).unwrap(),
        &vec![Atom::utf8("published")]
    );

    // Projection 3: Tree projection of Folder#2
    let children = fabric
        .project_hypergraph(main, r_parent, &Atom::reference(folder2))
        .unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(
        children[0].bindings.get(&r_child),
        Some(&Atom::reference(doc9))
    );

    // Projection 4: Lineage query on A5 ("published") walks `causes` only
    let lineage = fabric.trace_lineage(main, aid("A5")).unwrap();
    let lineage_ids: Vec<AssertionId> = lineage.iter().map(|a| a.aid).collect();
    assert!(lineage_ids.contains(&aid("A5")));
    assert!(lineage_ids.contains(&aid("A4")));
    assert!(lineage_ids.contains(&aid("A1")));
    assert!(lineage_ids.contains(&aid("A2")));

    // Projection 5: Diff(Main, F_draft)
    let diff = fabric.diff(main, f_draft).unwrap();
    assert_eq!(diff.added, vec![aid("A6")]);
    assert_eq!(diff.superseded, vec![aid("A1")]);
    assert!(diff.retracted.is_empty());

    // Verify Overlay(Main ⊕ F_draft) yields revised title + published status
    let overlay_active = fabric.overlay_active(main, f_draft).unwrap();
    assert!(overlay_active.iter().any(|a| a.aid == aid("A6")));
    assert!(overlay_active.iter().any(|a| a.aid == aid("A5")));
    assert!(!overlay_active.iter().any(|a| a.aid == aid("A1")));

    // Timeline projection includes retracted/superseded A2 with active_in_frame = false
    let timeline = fabric.project_timeline(main, doc9).unwrap();
    let a2_entry = timeline
        .iter()
        .find(|e| e.assertion.aid == aid("A2"))
        .unwrap();
    assert!(!a2_entry.active_in_frame);
    let a5_entry = timeline
        .iter()
        .find(|e| e.assertion.aid == aid("A5"))
        .unwrap();
    assert!(a5_entry.active_in_frame);

    assert!(fabric.verify_all_axioms().is_ok());
}

#[test]
fn bitemporal_retroactive_correction_and_pin() {
    let mut fabric = MemoryFabric::new();
    let mut clock = HlcClock::new(1);
    let main = fabric.main_frame();
    let actor = id("hr");
    let emp = id("Emp#1");
    let r_subject = role("subject");
    let r_value = role("value");
    let k_salary = kind("emp:salary");

    // Recorded on day 10: salary = 100k valid [1, +inf)
    let a1 = Assertion::builder(
        aid("sal1"),
        k_salary,
        AssertionOp::Assert,
        clock.tick(10),
        actor,
    )
    .bind(r_subject, Atom::reference(emp))
    .bind(r_value, Atom::int64(100_000))
    .valid_interval(ValidInterval::from(1).unwrap())
    .build()
    .unwrap();
    fabric.append(main, a1).unwrap();

    // Pin historical frame as of day 10, evaluating valid_at = day 5.
    let as_of_day10 = fabric
        .pin(main, FrameId::from_label("frame:day10"), None, Some(5))
        .unwrap();

    // Recorded on day 20: retroactive correction for valid window [1, 10)
    let a2 = Assertion::builder(
        aid("sal2"),
        k_salary,
        AssertionOp::Assert,
        clock.tick(20),
        actor,
    )
    .bind(r_subject, Atom::reference(emp))
    .bind(r_value, Atom::int64(120_000))
    .supersede(aid("sal1"))
    .valid_interval(ValidInterval::new(1, 10).unwrap())
    .build()
    .unwrap();
    fabric.append(main, a2).unwrap();

    let now_about_day5 = fabric
        .pin(main, FrameId::from_label("frame:now_v5"), None, Some(5))
        .unwrap();

    let old_belief = fabric.project_document(as_of_day10, emp).unwrap();
    assert_eq!(
        old_belief.fields.get(&(k_salary, r_value)).unwrap(),
        &vec![Atom::int64(100_000)]
    );

    let corrected_belief = fabric.project_document(now_about_day5, emp).unwrap();
    assert_eq!(
        corrected_belief.fields.get(&(k_salary, r_value)).unwrap(),
        &vec![Atom::int64(120_000)]
    );

    // Pinned frames reject writes
    let bad = Assertion::builder(
        aid("sal3"),
        k_salary,
        AssertionOp::Assert,
        clock.tick(30),
        actor,
    )
    .bind(r_subject, Atom::reference(emp))
    .bind(r_value, Atom::int64(150_000))
    .build()
    .unwrap();
    assert!(matches!(
        fabric.append(as_of_day10, bad),
        Err(AxiomError::ReadOnlyPinnedFrame(_))
    ));
}

#[test]
fn merge_policies_strict_lww_coexist_and_lattice() {
    let r_subject = role("subject");
    let r_value = role("value");
    let k_email = kind("user:email");
    let k_score = kind("game:score");
    let u1 = id("User#1");
    let actor = id("sys");

    // 1. Strict rejects conflict without mutating target
    {
        let mut fabric = MemoryFabric::new();
        let mut clock = HlcClock::new(1);
        let main = fabric.main_frame();
        let base = Assertion::builder(
            aid("e0"),
            k_email,
            AssertionOp::Assert,
            clock.tick(1),
            actor,
        )
        .bind(r_subject, Atom::reference(u1))
        .bind(r_value, Atom::utf8("orig@x.com"))
        .build()
        .unwrap();
        fabric.append(main, base).unwrap();

        let branch = fabric.fork(main, FrameId::from_label("f:b")).unwrap();
        let main_edit = Assertion::builder(
            aid("e1"),
            k_email,
            AssertionOp::Assert,
            clock.tick(2),
            actor,
        )
        .bind(r_subject, Atom::reference(u1))
        .bind(r_value, Atom::utf8("main@x.com"))
        .supersede(aid("e0"))
        .build()
        .unwrap();
        let branch_edit = Assertion::builder(
            aid("e2"),
            k_email,
            AssertionOp::Assert,
            clock.tick(3),
            actor,
        )
        .bind(r_subject, Atom::reference(u1))
        .bind(r_value, Atom::utf8("branch@x.com"))
        .supersede(aid("e0"))
        .build()
        .unwrap();
        fabric.append(main, main_edit).unwrap();
        fabric.append(branch, branch_edit).unwrap();

        let err = fabric.merge(main, branch, actor, &mut clock).unwrap_err();
        assert!(matches!(err, AxiomError::StrictSlotConflict { .. }));
        // Target remains isolated and unchanged after aborted merge
        assert!(fabric.is_active(main, aid("e1")).unwrap());
        assert!(!fabric.reachable_ids(main).unwrap().contains(&aid("e2")));
    }

    // 2. LastWriteWins picks highest (t_assert, aid) and emits resolution assertion
    {
        let mut fabric = MemoryFabric::new();
        let mut clock = HlcClock::new(1);
        let main = fabric.main_frame();
        let p_lww = PolicyId::from_label("policy:lww");
        fabric
            .policies
            .define(p_lww, ResolutionPolicy::LastWriteWins);
        fabric.set_frame_policy(main, p_lww).unwrap();

        fabric
            .append(
                main,
                Assertion::builder(
                    aid("e0"),
                    k_email,
                    AssertionOp::Assert,
                    clock.tick(1),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::utf8("orig@x.com"))
                .build()
                .unwrap(),
            )
            .unwrap();
        let branch = fabric.fork(main, FrameId::from_label("f:lww")).unwrap();
        fabric
            .append(
                main,
                Assertion::builder(
                    aid("e1"),
                    k_email,
                    AssertionOp::Assert,
                    clock.tick(2),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::utf8("older@x.com"))
                .supersede(aid("e0"))
                .build()
                .unwrap(),
            )
            .unwrap();
        fabric
            .append(
                branch,
                Assertion::builder(
                    aid("e2"),
                    k_email,
                    AssertionOp::Assert,
                    clock.tick(10),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::utf8("newer@x.com"))
                .supersede(aid("e0"))
                .build()
                .unwrap(),
            )
            .unwrap();

        let report = fabric.merge(main, branch, actor, &mut clock).unwrap();
        assert_eq!(report.resolution_assertions.len(), 1);
        let doc = fabric.project_document(main, u1).unwrap();
        assert_eq!(
            doc.fields.get(&(k_email, r_value)).unwrap(),
            &vec![Atom::utf8("newer@x.com")]
        );
        assert!(fabric.verify_all_axioms().is_ok());
    }

    // 3. Coexist keeps both assertions active
    {
        let mut fabric = MemoryFabric::new();
        let mut clock = HlcClock::new(1);
        let main = fabric.main_frame();
        let p_co = PolicyId::from_label("policy:coexist");
        fabric.policies.define(p_co, ResolutionPolicy::Coexist);
        fabric.set_frame_policy(main, p_co).unwrap();

        fabric
            .append(
                main,
                Assertion::builder(
                    aid("e0"),
                    k_email,
                    AssertionOp::Assert,
                    clock.tick(1),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::utf8("orig@x.com"))
                .build()
                .unwrap(),
            )
            .unwrap();
        let branch = fabric.fork(main, FrameId::from_label("f:co")).unwrap();
        fabric
            .append(
                main,
                Assertion::builder(
                    aid("e1"),
                    k_email,
                    AssertionOp::Assert,
                    clock.tick(2),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::utf8("a@x.com"))
                .supersede(aid("e0"))
                .build()
                .unwrap(),
            )
            .unwrap();
        fabric
            .append(
                branch,
                Assertion::builder(
                    aid("e2"),
                    k_email,
                    AssertionOp::Assert,
                    clock.tick(3),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::utf8("b@x.com"))
                .supersede(aid("e0"))
                .build()
                .unwrap(),
            )
            .unwrap();

        let report = fabric.merge(main, branch, actor, &mut clock).unwrap();
        assert_eq!(report.coexisting_conflicts.len(), 1);
        let doc = fabric.project_document(main, u1).unwrap();
        assert_eq!(doc.fields.get(&(k_email, r_value)).unwrap().len(), 2);
        assert!(fabric.verify_all_axioms().is_ok());
    }

    // 4. Lattice(MaxInt) emits deterministic max value superseding both claims
    {
        let mut fabric = MemoryFabric::new();
        let mut clock = HlcClock::new(1);
        let main = fabric.main_frame();
        let p_lat = PolicyId::from_label("policy:lattice");
        fabric.policies.define(p_lat, ResolutionPolicy::Strict);
        fabric.policies.set_kind_override(
            p_lat,
            k_score,
            ResolutionPolicy::Lattice(LatticeOp::MaxInt),
        );
        fabric.set_frame_policy(main, p_lat).unwrap();

        fabric
            .append(
                main,
                Assertion::builder(
                    aid("s0"),
                    k_score,
                    AssertionOp::Assert,
                    clock.tick(1),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::int64(10))
                .build()
                .unwrap(),
            )
            .unwrap();
        let branch = fabric.fork(main, FrameId::from_label("f:lat")).unwrap();
        fabric
            .append(
                main,
                Assertion::builder(
                    aid("s1"),
                    k_score,
                    AssertionOp::Assert,
                    clock.tick(2),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::int64(42))
                .supersede(aid("s0"))
                .build()
                .unwrap(),
            )
            .unwrap();
        fabric
            .append(
                branch,
                Assertion::builder(
                    aid("s2"),
                    k_score,
                    AssertionOp::Assert,
                    clock.tick(3),
                    actor,
                )
                .bind(r_subject, Atom::reference(u1))
                .bind(r_value, Atom::int64(99))
                .supersede(aid("s0"))
                .build()
                .unwrap(),
            )
            .unwrap();

        let report = fabric.merge(main, branch, actor, &mut clock).unwrap();
        assert_eq!(report.resolution_assertions.len(), 1);
        let doc = fabric.project_document(main, u1).unwrap();
        assert_eq!(
            doc.fields.get(&(k_score, r_value)).unwrap(),
            &vec![Atom::Lit(Literal::Int64(99))]
        );
        assert!(fabric.verify_all_axioms().is_ok());
    }
}

#[test]
fn enforces_axioms_on_invalid_mutations() {
    let mut fabric = MemoryFabric::new();
    let mut clock = HlcClock::new(1);
    let main = fabric.main_frame();
    let r_subject = role("subject");
    let r_value = role("value");
    let k_name = kind("user:name");
    let u1 = id("User#1");
    let actor = id("sys");

    // Empty bindings rejected
    let empty = Assertion::builder(
        aid("empty"),
        k_name,
        AssertionOp::Assert,
        clock.tick(1),
        actor,
    )
    .build();
    assert!(matches!(empty, Err(AxiomError::EmptyBindings)));

    // Axiom 7: Inverted / empty interval rejected
    assert!(matches!(
        ValidInterval::new(10, 10),
        Err(AxiomError::InvalidValidInterval { start: 10, end: 10 })
    ));
    assert!(matches!(
        ValidInterval::new(20, 10),
        Err(AxiomError::InvalidValidInterval { start: 20, end: 10 })
    ));

    // Axiom 2: Self-superseding cycle rejected
    let self_cycle = Assertion::builder(
        aid("cyc"),
        k_name,
        AssertionOp::Assert,
        clock.tick(2),
        actor,
    )
    .bind(r_subject, Atom::reference(u1))
    .bind(r_value, Atom::utf8("x"))
    .supersede(aid("cyc"))
    .build();
    assert!(matches!(self_cycle, Err(AxiomError::CausalCycle { .. })));

    // Axiom 3: Dangling supersession rejected
    let dangling = Assertion::builder(
        aid("dng"),
        k_name,
        AssertionOp::Assert,
        clock.tick(3),
        actor,
    )
    .bind(r_subject, Atom::reference(u1))
    .bind(r_value, Atom::utf8("x"))
    .supersede(aid("missing"))
    .build()
    .unwrap();
    assert!(matches!(
        fabric.append(main, dangling),
        Err(AxiomError::DanglingSupersession { .. })
    ));

    // Insert baseline valid assertion
    let a1 = Assertion::builder(
        aid("a1"),
        k_name,
        AssertionOp::Assert,
        clock.tick(10),
        actor,
    )
    .bind(r_subject, Atom::reference(u1))
    .bind(r_value, Atom::utf8("Ada"))
    .build()
    .unwrap();
    fabric.append(main, a1.clone()).unwrap();

    // Axiom 1: Duplicate AssertionId rejected
    assert!(matches!(
        fabric.append(main, a1),
        Err(AxiomError::DuplicateAssertion(_))
    ));

    // Axiom 6: Non-monotonic assertion time rejected
    let earlier_ts = axiom_core::HlcTimestamp::new(5, 0, 1);
    let non_mono = Assertion::builder(aid("a2"), k_name, AssertionOp::Assert, earlier_ts, actor)
        .bind(r_subject, Atom::reference(u1))
        .bind(r_value, Atom::utf8("Grace"))
        .supersede(aid("a1"))
        .build()
        .unwrap();
    assert!(matches!(
        fabric.append(main, non_mono),
        Err(AxiomError::NonMonotonicAssertionTime { .. })
    ));

    // Axiom 8: Strict slot conflict without superseding rejected
    let conflict = Assertion::builder(
        aid("a3"),
        k_name,
        AssertionOp::Assert,
        clock.tick(11),
        actor,
    )
    .bind(r_subject, Atom::reference(u1))
    .bind(r_value, Atom::utf8("Grace"))
    .build()
    .unwrap();
    assert!(matches!(
        fabric.append(main, conflict),
        Err(AxiomError::StrictSlotConflict { .. })
    ));

    // Retract cleanly retires active state while remaining in timeline
    let retract = Assertion::builder(
        aid("a4"),
        k_name,
        AssertionOp::Retract,
        clock.tick(12),
        actor,
    )
    .bind(r_subject, Atom::reference(u1))
    .supersede(aid("a1"))
    .build()
    .unwrap();
    fabric.append(main, retract).unwrap();
    assert!(!fabric.is_active(main, aid("a1")).unwrap());
    assert!(!fabric.is_active(main, aid("a4")).unwrap());
    assert!(fabric.project_document(main, u1).unwrap().fields.is_empty());
    assert!(fabric.verify_all_axioms().is_ok());
}
