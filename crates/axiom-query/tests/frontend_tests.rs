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
