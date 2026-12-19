use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, Identity, KindId, RoleId, SlotKeySpec,
    ValidInterval,
};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_query::{
    LogicalPlan, PhysicalOp, execute_wcoj, leapfrog_intersect, lower_to_ir, parse_aql, plan_query,
};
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
fn wcoj_leapfrog_intersect_matches_naive_intersection() {
    let a: Vec<Atom> = [1, 3, 5, 7, 9, 11, 13]
        .into_iter()
        .map(Atom::int64)
        .collect();
    let b: Vec<Atom> = [2, 3, 7, 8, 11, 12].into_iter().map(Atom::int64).collect();
    let c: Vec<Atom> = [3, 4, 5, 7, 11, 15].into_iter().map(Atom::int64).collect();
    let out = leapfrog_intersect(&[&a, &b, &c]);
    assert_eq!(out, vec![Atom::int64(3), Atom::int64(7), Atom::int64(11)]);
}

#[test]
fn wcoj_cyclic_triangle_overlay_and_bitemporal_at() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m43-tri"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let main = engine.main_frame();
    let draft = FrameId::from_label("frame:draft");
    let k_edge = kind("rel:edge");
    let r_parent = role("parent");
    let r_child = role("child");
    let actor = id("actor:g");

    engine.register_slot_key(k_edge, SlotKeySpec::roles([r_parent, r_child]));

    // Main has triangle (1 -> 2 -> 3 -> 1) + dangling edge (3 -> 4).
    let edges = [
        (1, 2, 10, 100),
        (2, 3, 10, 100),
        (3, 1, 10, 100),
        (3, 4, 10, 100),
    ];
    for (i, (p, c, vs, ve)) in edges.into_iter().enumerate() {
        let ts = engine.clock().tick(10 + i as u64);
        engine
            .append(
                main,
                Assertion::builder(
                    aid(&format!("e-{i}")),
                    k_edge,
                    AssertionOp::Assert,
                    ts,
                    actor,
                )
                .bind(r_parent, Atom::int64(p))
                .bind(r_child, Atom::int64(c))
                .valid_interval(ValidInterval::new(vs, ve).unwrap())
                .build()
                .unwrap(),
            )
            .unwrap();
    }

    // Draft adds edge (4 -> 2) valid at [50, 100), completing triangle (2 -> 3 -> 4 -> 2).
    engine.fork(main, draft).unwrap();
    let ts1 = engine.clock().tick(20);
    engine
        .append(
            draft,
            Assertion::builder(aid("d-1"), k_edge, AssertionOp::Assert, ts1, actor)
                .bind(r_parent, Atom::int64(4))
                .bind(r_child, Atom::int64(2))
                .valid_interval(ValidInterval::new(50, 100).unwrap())
                .build()
                .unwrap(),
        )
        .unwrap();

    // Main alone has 3 rotations of triangle (1,2,3).
    let q_main = lower_to_ir(
        &parse_aql(
            r#"
            FIND ?a, ?b, ?c
            IN "main"
            WHERE
              (kind: "rel:edge", parent: ?a, child: ?b),
              (kind: "rel:edge", parent: ?b, child: ?c),
              (kind: "rel:edge", parent: ?c, child: ?a)
            "#,
        )
        .unwrap(),
    )
    .unwrap();
    let LogicalPlan::HypergraphQuery(ir_main) = q_main else {
        panic!("expected HypergraphQuery");
    };
    let plan = plan_query(&engine, &ir_main).unwrap();
    assert!(matches!(plan.root_op, PhysicalOp::WcojLeapfrog { .. }));
    assert!(plan.format_tree().contains("WcojLeapfrog"));
    let rows_main = execute_wcoj(&engine, &ir_main, &plan.var_order, &plan.pushed_filters).unwrap();
    assert_eq!(rows_main.len(), 3);

    // Overlay(main, draft) has triangles (1,2,3), (2,3,4), AND (1,2,4,3)? No, just 2 directed 3-cycles = 6 rows!
    let q_ov = lower_to_ir(
        &parse_aql(
            r#"
            FIND ?a, ?b, ?c
            IN OVERLAY("main", "frame:draft")
            WHERE
              (kind: "rel:edge", parent: ?a, child: ?b),
              (kind: "rel:edge", parent: ?b, child: ?c),
              (kind: "rel:edge", parent: ?c, child: ?a)
            "#,
        )
        .unwrap(),
    )
    .unwrap();
    let LogicalPlan::HypergraphQuery(ir_ov) = q_ov else {
        panic!("expected HypergraphQuery");
    };
    let plan_ov = plan_query(&engine, &ir_ov).unwrap();
    let rows_ov =
        execute_wcoj(&engine, &ir_ov, &plan_ov.var_order, &plan_ov.pushed_filters).unwrap();
    assert_eq!(rows_ov.len(), 6);

    // AT 20 on draft sees only triangle (1,2,3) because (4->3) starts at 50!
    let q_at = lower_to_ir(
        &parse_aql(
            r#"
            FIND ?a, ?b, ?c
            IN "frame:draft" AT 20
            WHERE
              (kind: "rel:edge", parent: ?a, child: ?b),
              (kind: "rel:edge", parent: ?b, child: ?c),
              (kind: "rel:edge", parent: ?c, child: ?a)
            "#,
        )
        .unwrap(),
    )
    .unwrap();
    let LogicalPlan::HypergraphQuery(ir_at) = q_at else {
        panic!("expected HypergraphQuery");
    };
    let plan_at = plan_query(&engine, &ir_at).unwrap();
    let rows_at =
        execute_wcoj(&engine, &ir_at, &plan_at.var_order, &plan_at.pushed_filters).unwrap();
    assert_eq!(rows_at.len(), 3);
}

#[test]
fn wcoj_nary_hypergraph_join_and_incidence_probe_plan() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m43-nary"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let main = engine.main_frame();
    let k_sale = kind("tx:sale");
    let k_rev = kind("tx:review");
    let r_buyer = role("buyer");
    let r_item = role("item");
    let r_store = role("store");
    let r_author = role("author");
    let actor = id("actor:s");

    engine.register_slot_key(k_sale, SlotKeySpec::UniquePerAssertion);
    engine.register_slot_key(k_rev, SlotKeySpec::UniquePerAssertion);

    let ts = engine.clock().tick(1);
    engine
        .append(
            main,
            Assertion::builder(aid("s1"), k_sale, AssertionOp::Assert, ts, actor)
                .bind(r_buyer, Atom::utf8("alice"))
                .bind(r_item, Atom::utf8("book"))
                .bind(r_store, Atom::utf8("nyc"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let ts = engine.clock().tick(2);
    engine
        .append(
            main,
            Assertion::builder(aid("s2"), k_sale, AssertionOp::Assert, ts, actor)
                .bind(r_buyer, Atom::utf8("bob"))
                .bind(r_item, Atom::utf8("pen"))
                .bind(r_store, Atom::utf8("sf"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let ts = engine.clock().tick(3);
    engine
        .append(
            main,
            Assertion::builder(aid("r1"), k_rev, AssertionOp::Assert, ts, actor)
                .bind(r_author, Atom::utf8("alice"))
                .bind(r_item, Atom::utf8("book"))
                .build()
                .unwrap(),
        )
        .unwrap();

    // Multi-pattern n-ary join
    let LogicalPlan::HypergraphQuery(ir) = lower_to_ir(
        &parse_aql(
            r#"
            FIND ?u, ?p, ?s
            WHERE
              (kind: "tx:sale", buyer: ?u, item: ?p, store: ?s),
              (kind: "tx:review", author: ?u, item: ?p)
            "#,
        )
        .unwrap(),
    )
    .unwrap() else {
        panic!("expected HypergraphQuery");
    };
    let plan = plan_query(&engine, &ir).unwrap();
    let rows = execute_wcoj(&engine, &ir, &plan.var_order, &plan.pushed_filters).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].contains(&Atom::utf8("nyc")));

    // Single pattern with constant selects IncidenceProbe
    let LogicalPlan::HypergraphQuery(ir_single) = lower_to_ir(
        &parse_aql(r#"FIND ?s WHERE (kind: "tx:sale", buyer: "alice", store: ?s)"#).unwrap(),
    )
    .unwrap() else {
        panic!("expected HypergraphQuery");
    };
    let plan_single = plan_query(&engine, &ir_single).unwrap();
    assert!(matches!(
        plan_single.root_op,
        PhysicalOp::IncidenceProbe { .. }
    ));
    assert!(plan_single.format_tree().contains("IncidenceProbe"));
}
