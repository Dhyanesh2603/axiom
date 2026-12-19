use std::collections::BTreeMap;

use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, Identity, KindId, RoleId, SlotKeySpec,
};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_query::{IncrementalView, QueryEngine, QueryResult};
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

fn zset_from_result(res: QueryResult) -> BTreeMap<Vec<Atom>, i64> {
    let QueryResult::Rows { rows, .. } = res else {
        panic!("expected Rows");
    };
    let mut map = BTreeMap::new();
    for r in rows {
        *map.entry(r).or_insert(0) += 1;
    }
    map
}

#[test]
fn incremental_view_matches_full_recomputation_across_appends_updates_retracts_and_triangles() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m44-diff-view"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let main = engine.main_frame();
    let k_edge = kind("rel:edge");
    let r_parent = role("parent");
    let r_child = role("child");
    let actor = id("actor:v");
    engine.register_slot_key(k_edge, SlotKeySpec::roles([r_parent, r_child]));

    let aql = r#"
        FIND ?a, ?b, ?c
        IN "main"
        WHERE
          (kind: "rel:edge", parent: ?a, child: ?b),
          (kind: "rel:edge", parent: ?b, child: ?c),
          (kind: "rel:edge", parent: ?c, child: ?a)
    "#;

    // Seed graph with 1 triangle (1->2->3->1) + noise edges.
    let seed_edges = [
        (1, 2, "e12"),
        (2, 3, "e23"),
        (3, 1, "e31"),
        (10, 11, "e1011"),
    ];
    for (i, (p, c, name)) in seed_edges.into_iter().enumerate() {
        let ts = engine.clock().tick(10 + i as u64);
        engine
            .append(
                main,
                Assertion::builder(aid(name), k_edge, AssertionOp::Assert, ts, actor)
                    .bind(r_parent, Atom::int64(p))
                    .bind(r_child, Atom::int64(c))
                    .build()
                    .unwrap(),
            )
            .unwrap();
    }

    let mut view = IncrementalView::create(&engine, aql).unwrap();
    assert_eq!(
        view.zset(),
        &zset_from_result(QueryEngine::execute(&engine, aql).unwrap())
    );
    assert_eq!(view.rows().len(), 3);

    // 1. Add simultaneous batch completing a second triangle (2->3->4->2) in ONE refresh wave!
    let ts1 = engine.clock().tick(20);
    let ts2 = engine.clock().tick(21);
    engine
        .append_batch(
            main,
            &[
                Assertion::builder(aid("e34"), k_edge, AssertionOp::Assert, ts1, actor)
                    .bind(r_parent, Atom::int64(3))
                    .bind(r_child, Atom::int64(4))
                    .build()
                    .unwrap(),
                Assertion::builder(aid("e42"), k_edge, AssertionOp::Assert, ts2, actor)
                    .bind(r_parent, Atom::int64(4))
                    .bind(r_child, Atom::int64(2))
                    .build()
                    .unwrap(),
            ],
        )
        .unwrap();
    let d1 = view.refresh(&engine).unwrap();
    assert_eq!(d1.delta_assertions_processed, 2);
    assert_eq!(d1.inserted_rows.len(), 3);
    assert!(d1.deleted_rows.is_empty());
    assert_eq!(
        view.zset(),
        &zset_from_result(QueryEngine::execute(&engine, aql).unwrap())
    );

    // 2. Refresh with zero changes processes 0 delta assertions.
    let d_noop = view.refresh(&engine).unwrap();
    assert_eq!(d_noop.delta_assertions_processed, 0);

    // 3. Retract edge (2->3) which belongs to BOTH triangles!
    let ts3 = engine.clock().tick(30);
    engine
        .append(
            main,
            Assertion::builder(aid("ret23"), k_edge, AssertionOp::Retract, ts3, actor)
                .bind(r_parent, Atom::int64(2))
                .bind(r_child, Atom::int64(3))
                .supersede(aid("e23"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let d2 = view.refresh(&engine).unwrap();
    assert_eq!(d2.delta_assertions_processed, 1);
    assert_eq!(d2.deleted_rows.len(), 6);
    assert!(view.rows().is_empty());
    assert_eq!(
        view.zset(),
        &zset_from_result(QueryEngine::execute(&engine, aql).unwrap())
    );

    // 4. Re-add edge (2->3) and verify both triangles reappear identically.
    let ts4 = engine.clock().tick(40);
    engine
        .append(
            main,
            Assertion::builder(aid("e23-re"), k_edge, AssertionOp::Assert, ts4, actor)
                .bind(r_parent, Atom::int64(2))
                .bind(r_child, Atom::int64(3))
                .build()
                .unwrap(),
        )
        .unwrap();
    let d3 = view.refresh(&engine).unwrap();
    assert_eq!(d3.delta_assertions_processed, 1);
    assert_eq!(d3.inserted_rows.len(), 6);
    assert_eq!(
        view.zset(),
        &zset_from_result(QueryEngine::execute(&engine, aql).unwrap())
    );
}

#[test]
fn end_to_end_aql_diff_lineage_impact_timeline_aggregates_and_explain() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m44-e2e"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let main = engine.main_frame();
    let branch = FrameId::from_label("frame:b1");
    let k_score = kind("user:score");
    let r_sub = role("subject");
    let r_val = role("value");
    let actor = id("actor:e2e");

    for (i, val) in [10i64, 50, 80, 120].into_iter().enumerate() {
        let ts = engine.clock().tick(10 + i as u64);
        engine
            .append(
                main,
                Assertion::builder(
                    aid(&format!("u-{i}")),
                    k_score,
                    AssertionOp::Assert,
                    ts,
                    actor,
                )
                .bind(
                    r_sub,
                    Atom::reference(Identity::from_label(&format!("U#{i}"))),
                )
                .bind(r_val, Atom::int64(val))
                .build()
                .unwrap(),
            )
            .unwrap();
    }

    // Add causal update on branch for DIFF, LINEAGE, IMPACT, TIMELINE.
    engine.fork(main, branch).unwrap();
    let ts_upd = engine.clock().tick(50);
    engine
        .append(
            branch,
            Assertion::builder(aid("u-1-upd"), k_score, AssertionOp::Assert, ts_upd, actor)
                .bind(r_sub, Atom::reference(id("U#1")))
                .bind(r_val, Atom::int64(99))
                .supersede(aid("u-1"))
                .cause(aid("u-1"))
                .build()
                .unwrap(),
        )
        .unwrap();

    // Aggregates with FILTER pushdown (`50, 80, 120` -> COUNT=3, SUM=250, MIN=50, MAX=120).
    let QueryResult::Rows { rows, .. } = QueryEngine::execute(
        &engine,
        r#"
        FIND COUNT(?u), SUM(?s), MIN(?s), MAX(?s)
        IN "main"
        WHERE (kind: "user:score", subject: ?u, value: ?s)
        FILTER ?s >= 50
        "#,
    )
    .unwrap() else {
        panic!("expected Rows");
    };
    assert_eq!(
        rows,
        vec![vec![
            Atom::uint64(3),
            Atom::int64(250),
            Atom::int64(50),
            Atom::int64(120),
        ]]
    );

    // ORDER BY DESC + LIMIT
    let QueryResult::Rows { rows: top2, .. } = QueryEngine::execute(
        &engine,
        r#"
        FIND ?s
        IN "main"
        WHERE (kind: "user:score", subject: ?u, value: ?s)
        ORDER BY ?s DESC
        LIMIT 2
        "#,
    )
    .unwrap() else {
        panic!("expected Rows");
    };
    assert_eq!(top2, vec![vec![Atom::int64(120)], vec![Atom::int64(80)]]);

    // DIFF, LINEAGE, IMPACT, TIMELINE, EXPLAIN
    let QueryResult::Diff(diff) =
        QueryEngine::execute(&engine, r#"DIFF("main", "frame:b1")"#).unwrap()
    else {
        panic!("expected Diff");
    };
    assert_eq!(diff.added, vec![aid("u-1-upd")]);

    let QueryResult::Assertions(lineage) =
        QueryEngine::execute(&engine, r#"LINEAGE(@"u-1-upd" IN "frame:b1")"#).unwrap()
    else {
        panic!("expected Assertions");
    };
    assert_eq!(lineage.len(), 2);

    let QueryResult::Assertions(impact) =
        QueryEngine::execute(&engine, r#"IMPACT(@"u-1" IN "frame:b1")"#).unwrap()
    else {
        panic!("expected Assertions");
    };
    assert_eq!(impact.len(), 2);

    let QueryResult::Timeline(tl) =
        QueryEngine::execute(&engine, r#"TIMELINE(@"U#1" IN "frame:b1")"#).unwrap()
    else {
        panic!("expected Timeline");
    };
    assert_eq!(tl.len(), 2);

    let QueryResult::Explain(plan_text) = QueryEngine::execute(
        &engine,
        r#"EXPLAIN FIND ?s WHERE (kind: "user:score", subject: ?u, value: ?s) FILTER ?s >= 50"#,
    )
    .unwrap() else {
        panic!("expected Explain");
    };
    assert!(plan_text.contains("ArchetypeVectorScan"));
    assert!(plan_text.contains("FilterPushdown"));
}
