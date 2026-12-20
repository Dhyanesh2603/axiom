use axiom_core::{Atom, FrameId, Identity};
use axiom_query::{
    AggFunc, IrFrameExpr, IrProjection, LogicalPlan, QueryError, lower_to_ir, parse_aql,
};

#[test]
fn parses_and_lowers_nary_overlay_query_with_comments() {
    let aql = r#"
        -- Find triangles across overlaid frames
        FIND ?a, ?b, ?c
        IN OVERLAY("frame:main", "frame:draft")
        WHERE
          (kind: "rel:edge", parent: ?a, child: ?b),
          (kind: "rel:edge", parent: ?b, child: ?c),
          (kind: "rel:edge", parent: ?c, child: ?a)
        FILTER ?a != @"skip" AND ?b >= 10
        ORDER BY ?a DESC
        LIMIT 25
    "#;
    let ast = parse_aql(aql).unwrap();
    let ir = lower_to_ir(&ast).unwrap();
    let LogicalPlan::HypergraphQuery(q) = ir else {
        panic!("expected HypergraphQuery");
    };
    assert_eq!(q.patterns.len(), 3);
    assert_eq!(q.filters.len(), 2);
    assert_eq!(q.limit, Some(25));
    assert!(q.order_by.unwrap().descending);
    assert_eq!(
        q.frame,
        IrFrameExpr::Overlay(vec![
            FrameId::from_label("frame:main"),
            FrameId::from_label("frame:draft"),
        ])
    );
    assert_eq!(
        q.projection,
        IrProjection::Vars(vec!["a".to_owned(), "b".to_owned(), "c".to_owned()])
    );
    assert_eq!(q.filters[0].var, "a");
    assert!(matches!(
        &q.filters[0].rhs,
        axiom_query::IrFilterRhs::Const(a) if *a == Atom::reference(Identity::from_label("skip"))
    ));
}

#[test]
fn parses_aggregates_at_diff_lineage_impact_timeline_and_explain() {
    let agg = lower_to_ir(
        &parse_aql(
            r#"FIND COUNT(?u), SUM(?s) IN "main" AT 500 WHERE (kind: "score", subject: ?u, value: ?s)"#,
        )
        .unwrap(),
    )
    .unwrap();
    let LogicalPlan::HypergraphQuery(q) = agg else {
        panic!("expected HypergraphQuery");
    };
    assert_eq!(
        q.frame,
        IrFrameExpr::At {
            frame: FrameId::from_label("frame:main"),
            valid_at: 500,
        }
    );
    assert_eq!(
        q.projection,
        IrProjection::Aggregates(vec![
            (AggFunc::Count, "u".to_owned()),
            (AggFunc::Sum, "s".to_owned()),
        ])
    );

    assert!(matches!(
        lower_to_ir(&parse_aql(r#"DIFF("main", "branch:1")"#).unwrap()).unwrap(),
        LogicalPlan::Diff { .. }
    ));
    assert!(matches!(
        lower_to_ir(&parse_aql(r#"LINEAGE(@"a1" IN "main")"#).unwrap()).unwrap(),
        LogicalPlan::Lineage { .. }
    ));
    assert!(matches!(
        lower_to_ir(&parse_aql(r#"IMPACT(@"a1" IN "main")"#).unwrap()).unwrap(),
        LogicalPlan::Impact { .. }
    ));
    assert!(matches!(
        lower_to_ir(&parse_aql(r#"TIMELINE(@"E#1" IN "main")"#).unwrap()).unwrap(),
        LogicalPlan::Timeline { .. }
    ));
    assert!(matches!(
        lower_to_ir(&parse_aql(r#"EXPLAIN FIND ?x WHERE (kind: "doc", subject: ?x)"#).unwrap())
            .unwrap(),
        LogicalPlan::Explain(_)
    ));
}

#[test]
fn rejects_unbound_variables_and_mixed_aggregates() {
    let unbound = parse_aql(r#"FIND ?missing WHERE (kind: "k", subject: ?x)"#).unwrap();
    assert!(matches!(
        lower_to_ir(&unbound),
        Err(QueryError::Validation(_))
    ));

    let mixed = parse_aql(r#"FIND ?x, COUNT(?x) WHERE (kind: "k", subject: ?x)"#).unwrap();
    assert!(matches!(
        lower_to_ir(&mixed),
        Err(QueryError::Validation(_))
    ));

    assert!(matches!(
        parse_aql(r#"FIND ?x WHERE (kind: "k", subject: ?x) FILTER ?y > 1"#)
            .and_then(|s| lower_to_ir(&s)),
        Err(QueryError::Validation(_))
    ));

    assert!(matches!(
        parse_aql(r#"FIND ?x WHERE (subject: ?x)"#),
        Err(QueryError::Parse { .. })
    ));
}

#[test]
fn parses_and_executes_similar_reach_and_structured_diff() {
    use axiom_core::{
        Assertion, AssertionId, AssertionOp, Atom, CanonicalF32, FrameId, Identity, KindId,
        Literal, RoleId, SlotKeySpec,
    };
    use axiom_engine::{AxiomEngine, EngineConfig};
    use axiom_query::{QueryEngine, QueryResult, describe_frame_diff};
    use axiom_storage::MemVfs;

    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(Identity::from_label("db:similar-reach"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let main = engine.main_frame();
    let actor = Identity::from_label("actor:q");

    // Seed cyclic graph: n1 -> n2 -> n3 -> n1, n3 -> n4.
    let k_edge = KindId::from_label("rel:edge");
    let r_p = RoleId::from_label("parent");
    let r_c = RoleId::from_label("child");
    engine.register_slot_key(k_edge, SlotKeySpec::roles([r_p, r_c]));
    for (i, (a, b)) in [(1, 2), (2, 3), (3, 1), (3, 4)].into_iter().enumerate() {
        let ts = engine.clock().tick(10 + i as u64);
        engine
            .append(
                main,
                Assertion::builder(
                    AssertionId::from_label(&format!("e{a}{b}")),
                    k_edge,
                    AssertionOp::Assert,
                    ts,
                    actor,
                )
                .bind(r_p, Atom::int64(a))
                .bind(r_c, Atom::int64(b))
                .build()
                .unwrap(),
            )
            .unwrap();
    }

    let QueryResult::Rows { columns, rows } = QueryEngine::execute(
        &engine,
        r#"REACH("rel:edge", "parent", "child", 1 IN "main" MAX 2)"#,
    )
    .unwrap() else {
        panic!("expected Rows");
    };
    assert_eq!(columns, vec!["node", "depth"]);
    assert_eq!(
        rows,
        vec![
            vec![Atom::int64(1), Atom::uint64(0)],
            vec![Atom::int64(2), Atom::uint64(1)],
            vec![Atom::int64(3), Atom::uint64(2)],
        ]
    );

    // Unbounded depth discovers n4 without looping infinitely on 3->1 cycle.
    let QueryResult::Rows { rows: all_rows, .. } = QueryEngine::execute(
        &engine,
        r#"REACH("rel:edge", "parent", "child", 1 IN "main")"#,
    )
    .unwrap() else {
        panic!("expected Rows");
    };
    assert_eq!(all_rows.len(), 4);
    assert_eq!(all_rows[3], vec![Atom::int64(4), Atom::uint64(3)]);

    // Seed embeddings on main & diverged branch.
    let k_doc = KindId::from_label("doc:emb");
    let r_subj = RoleId::from_label("subject");
    let r_vec = RoleId::from_label("vec");
    engine.register_slot_key(k_doc, SlotKeySpec::roles([r_subj]));

    let vec_atom = |v: [f32; 4]| {
        Atom::Lit(Literal::VecF32(
            v.into_iter().map(CanonicalF32::new).collect(),
        ))
    };
    let ts1 = engine.clock().tick(20);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("d1"),
                k_doc,
                AssertionOp::Assert,
                ts1,
                actor,
            )
            .bind(r_subj, Atom::reference(Identity::from_label("Doc#1")))
            .bind(r_vec, vec_atom([1.0, 0.0, 0.0, 0.0]))
            .build()
            .unwrap(),
        )
        .unwrap();
    let ts2 = engine.clock().tick(21);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("d2"),
                k_doc,
                AssertionOp::Assert,
                ts2,
                actor,
            )
            .bind(r_subj, Atom::reference(Identity::from_label("Doc#2")))
            .bind(r_vec, vec_atom([0.0, 1.0, 0.0, 0.0]))
            .build()
            .unwrap(),
        )
        .unwrap();

    let feat = FrameId::from_label("feature");
    engine.fork(main, feat).unwrap();
    let ts3 = engine.clock().tick(22);
    engine
        .append(
            feat,
            Assertion::builder(
                AssertionId::from_label("d3"),
                k_doc,
                AssertionOp::Assert,
                ts3,
                actor,
            )
            .bind(r_subj, Atom::reference(Identity::from_label("Doc#3")))
            .bind(r_vec, vec_atom([0.99, 0.01, 0.0, 0.0]))
            .build()
            .unwrap(),
        )
        .unwrap();

    // Main must NOT see Doc#3 from `feature`.
    let QueryResult::Rows {
        columns: s_cols,
        rows: main_sim,
    } = QueryEngine::execute(
        &engine,
        r#"SIMILAR [1.0, 0.0, 0.0, 0.0] TOP 2 IN "main" KIND "doc:emb" ROLE "vec" METRIC COSINE"#,
    )
    .unwrap()
    else {
        panic!("expected Rows");
    };
    assert_eq!(s_cols, vec!["aid", "entity", "score"]);
    assert_eq!(
        main_sim[0][0],
        Atom::Ref(AssertionId::from_label("d1").as_identity())
    );
    assert_eq!(
        main_sim[1][0],
        Atom::Ref(AssertionId::from_label("d2").as_identity())
    );

    // `feature` sees Doc#1 then Doc#3 via all-bucket SIMILAR without KIND/ROLE.
    let QueryResult::Rows { rows: feat_sim, .. } = QueryEngine::execute(
        &engine,
        r#"SIMILAR [1.0, 0.0, 0.0, 0.0] TOP 2 IN "feature""#,
    )
    .unwrap() else {
        panic!("expected Rows");
    };
    assert_eq!(
        feat_sim[0][0],
        Atom::Ref(AssertionId::from_label("d1").as_identity())
    );
    assert_eq!(
        feat_sim[1][0],
        Atom::Ref(AssertionId::from_label("d3").as_identity())
    );

    // EXPLAIN works for both SIMILAR and REACH.
    assert!(
        QueryEngine::explain(&engine, r#"SIMILAR [1, 0, 0, 0] TOP 1 IN "main""#)
            .unwrap()
            .contains("HnswVectorSearch")
    );
    assert!(
        QueryEngine::explain(
            &engine,
            r#"REACH("rel:edge", "parent", "child", 1 IN "main")"#
        )
        .unwrap()
        .contains("CycleSafeBfs")
    );

    // Structured DIFF rows describe exact added assertions.
    let QueryResult::Diff(diff) =
        QueryEngine::execute(&engine, r#"DIFF("main", "feature")"#).unwrap()
    else {
        panic!("expected Diff");
    };
    let diff_rows = describe_frame_diff(&engine, &diff);
    assert_eq!(diff_rows.len(), 1);
    assert_eq!(diff_rows[0].status, "added");
    assert_eq!(diff_rows[0].aid, AssertionId::from_label("d3"));
    assert_eq!(diff_rows[0].kind, k_doc);
    assert_eq!(diff_rows[0].binding_count, 2);
}
