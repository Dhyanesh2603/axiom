use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, RoleId};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_query::{IncrementalView, QueryEngine, QueryResult};
use axiom_storage::MemVfs;

fn insert_sale(
    engine: &mut AxiomEngine<MemVfs>,
    id_label: &str,
    dept: &str,
    amount: i64,
    ts_ms: u64,
) {
    let main = engine.main_frame();
    let ts = engine.clock().tick(ts_ms);
    let a = Assertion::builder(
        AssertionId::from_label(id_label),
        KindId::from_label("sale"),
        AssertionOp::Assert,
        ts,
        Identity::from_label("actor:pos"),
    )
    .bind(
        RoleId::from_label("subject"),
        Atom::reference(Identity::from_label(id_label)),
    )
    .bind(RoleId::from_label("dept"), Atom::utf8(dept))
    .bind(RoleId::from_label("amount"), Atom::int64(amount))
    .build()
    .unwrap();
    engine.append(main, a).unwrap();
}

#[test]
fn aql_group_by_avg_order_limit_and_validation() {
    let mut engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:v1-groupby")),
    )
    .unwrap();
    insert_sale(&mut engine, "s1", "books", 10, 1);
    insert_sale(&mut engine, "s2", "books", 20, 2);
    insert_sale(&mut engine, "s3", "games", 50, 3);
    insert_sale(&mut engine, "s4", "games", 70, 4);
    insert_sale(&mut engine, "s5", "music", 30, 5);

    let res = QueryEngine::execute(
        &engine,
        r#"FIND ?d, COUNT(?s), SUM(?a), MIN(?a), MAX(?a), AVG(?a)
           IN "main"
           WHERE (kind: "sale", subject: ?s, dept: ?d, amount: ?a)
           GROUP BY ?d
           ORDER BY ?d ASC
           LIMIT 2"#,
    )
    .unwrap();
    let QueryResult::Rows { columns, rows } = res else {
        panic!("expected rows");
    };
    assert_eq!(columns.len(), 6);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0],
        vec![
            Atom::utf8("books"),
            Atom::uint64(2),
            Atom::int64(30),
            Atom::int64(10),
            Atom::int64(20),
            Atom::float64(15.0),
        ]
    );
    assert_eq!(
        rows[1],
        vec![
            Atom::utf8("games"),
            Atom::uint64(2),
            Atom::int64(120),
            Atom::int64(50),
            Atom::int64(70),
            Atom::float64(60.0),
        ]
    );

    // Reject projecting a bare variable not in GROUP BY.
    let err = QueryEngine::execute(
        &engine,
        r#"FIND ?d, ?a, COUNT(?s)
           IN "main"
           WHERE (kind: "sale", subject: ?s, dept: ?d, amount: ?a)
           GROUP BY ?d"#,
    );
    assert!(err.is_err());
}

#[test]
fn incremental_view_checkpoint_roundtrips_and_resumes_deltas() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(Identity::from_label("db:v1-axview"));
    let aql = r#"FIND ?x, ?y, ?z IN "main" WHERE
        (kind: "edge", src: ?x, dst: ?y),
        (kind: "edge", src: ?y, dst: ?z),
        (kind: "edge", src: ?z, dst: ?x)"#;

    let add_edge = |eng: &mut AxiomEngine<MemVfs>, name: &str, u: &str, v: &str, t: u64| {
        let main = eng.main_frame();
        let ts = eng.clock().tick(t);
        let a = Assertion::builder(
            AssertionId::from_label(name),
            KindId::from_label("edge"),
            AssertionOp::Assert,
            ts,
            Identity::from_label("actor:g"),
        )
        .bind(
            RoleId::from_label("src"),
            Atom::reference(Identity::from_label(u)),
        )
        .bind(
            RoleId::from_label("dst"),
            Atom::reference(Identity::from_label(v)),
        )
        .build()
        .unwrap();
        eng.append(main, a).unwrap();
    };

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        add_edge(&mut engine, "e1", "a", "b", 1);
        add_edge(&mut engine, "e2", "b", "c", 2);
        add_edge(&mut engine, "e3", "c", "a", 3);
        let view = IncrementalView::create(&engine, aql).unwrap();
        assert_eq!(view.rows().len(), 3);
        view.save_checkpoint(&vfs, "triangles.axview").unwrap();
        engine.seal_segment().unwrap();
    }

    // Reopen engine and load view checkpoint, then mutate and resume O(delta) refresh.
    let mut engine = AxiomEngine::open(vfs.clone(), cfg).unwrap();
    let mut restored = IncrementalView::load_checkpoint(&vfs, "triangles.axview").unwrap();
    assert_eq!(restored.rows().len(), 3);

    // Add a second triangle sharing edge a->b (adds 3 more directed triangle rows).
    add_edge(&mut engine, "e4", "b", "d", 10);
    add_edge(&mut engine, "e5", "d", "a", 11);
    let delta = restored.refresh(&engine).unwrap();
    assert_eq!(delta.delta_assertions_processed, 2);
    assert_eq!(restored.rows().len(), 6);

    // Verify exact parity with fresh full WCOJ execution.
    let fresh = IncrementalView::create(&engine, aql).unwrap();
    assert_eq!(restored.zset(), fresh.zset());
}
