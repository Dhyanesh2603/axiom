use axiom_codec::{ByteWriter, crc32c};
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, Identity, KindId, RoleId, SlotKeySpec,
};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_query::{
    IncrementalView, QueryEngine, QueryResult, VIEW_CHECKPOINT_MAGIC, VIEW_CHECKPOINT_VERSION,
};
use axiom_storage::MemVfs;

#[test]
fn deep_explain_parses_iteratively_without_stack_overflow() {
    let engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:deep-explain")),
    )
    .unwrap();
    let mut aql = "EXPLAIN ".repeat(5_000);
    aql.push_str(r#"FIND ?x WHERE (kind: "sale", subject: ?x)"#);
    let res = QueryEngine::execute(&engine, &aql).unwrap();
    assert!(matches!(res, QueryResult::Explain(_)));
}

#[test]
fn sum_handles_mixed_uint64_and_negative_int64_accurately() {
    let mut engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:sum-mixed")),
    )
    .unwrap();
    let main = engine.main_frame();
    let k = KindId::from_label("ledger");
    let actor = Identity::from_label("actor:l");

    let t1 = engine.clock().tick(1);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("l1"),
                k,
                AssertionOp::Assert,
                t1,
                actor,
            )
            .bind(RoleId::from_label("grp"), Atom::utf8("g1"))
            .bind(RoleId::from_label("amt"), Atom::uint64(10))
            .build()
            .unwrap(),
        )
        .unwrap();
    let t2 = engine.clock().tick(2);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("l2"),
                k,
                AssertionOp::Assert,
                t2,
                actor,
            )
            .bind(RoleId::from_label("grp"), Atom::utf8("g1"))
            .bind(RoleId::from_label("amt"), Atom::int64(-3))
            .build()
            .unwrap(),
        )
        .unwrap();

    // Ungrouped SUM
    let r1 =
        QueryEngine::execute(&engine, r#"FIND SUM(?a) WHERE (kind: "ledger", amt: ?a)"#).unwrap();
    let QueryResult::Rows { rows, .. } = r1 else {
        panic!("expected rows");
    };
    assert_eq!(rows, vec![vec![Atom::uint64(7)]]);

    // Grouped SUM
    let r2 = QueryEngine::execute(
        &engine,
        r#"FIND ?g, SUM(?a) WHERE (kind: "ledger", grp: ?g, amt: ?a) GROUP BY ?g"#,
    )
    .unwrap();
    let QueryResult::Rows { rows, .. } = r2 else {
        panic!("expected rows");
    };
    assert_eq!(rows, vec![vec![Atom::utf8("g1"), Atom::uint64(7)]]);

    // Negative net result -> Int64(-5)
    let t3 = engine.clock().tick(3);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("l3"),
                k,
                AssertionOp::Assert,
                t3,
                actor,
            )
            .bind(RoleId::from_label("grp"), Atom::utf8("g1"))
            .bind(RoleId::from_label("amt"), Atom::int64(-12))
            .build()
            .unwrap(),
        )
        .unwrap();
    let r3 =
        QueryEngine::execute(&engine, r#"FIND SUM(?a) WHERE (kind: "ledger", amt: ?a)"#).unwrap();
    let QueryResult::Rows { rows, .. } = r3 else {
        panic!("expected rows");
    };
    assert_eq!(rows, vec![vec![Atom::int64(-5)]]);
}

#[test]
fn order_by_non_projected_variable_is_rejected() {
    let engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:order-proj")),
    )
    .unwrap();
    assert!(
        QueryEngine::execute(
            &engine,
            r#"FIND ?x WHERE (kind: "sale", subject: ?x, amount: ?y) ORDER BY ?y"#
        )
        .is_err()
    );
    assert!(
        QueryEngine::execute(
            &engine,
            r#"FIND ?d, COUNT(?y) WHERE (kind: "sale", dept: ?d, amount: ?y) GROUP BY ?d ORDER BY ?y"#
        )
        .is_err()
    );
}

#[test]
fn ground_zero_var_pattern_works_in_wcoj_and_incremental_view() {
    let mut engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:ground-pat")),
    )
    .unwrap();
    let main = engine.main_frame();
    let actor = Identity::from_label("actor:flag");
    let k_flag = KindId::from_label("flag");
    let k_user = KindId::from_label("user");
    let r_status = RoleId::from_label("status");
    let r_name = RoleId::from_label("name");

    engine.register_slot_key(k_flag, SlotKeySpec::roles([RoleId::from_label("key")]));

    let aql = r#"FIND ?n WHERE (kind: "flag", status: "on"), (kind: "user", name: ?n)"#;
    let mut view = IncrementalView::create(&engine, aql).unwrap();
    assert!(view.rows().is_empty());

    // Insert user while flag is absent -> still empty.
    let t1 = engine.clock().tick(1);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("u1"),
                k_user,
                AssertionOp::Assert,
                t1,
                actor,
            )
            .bind(r_name, Atom::utf8("Alice"))
            .build()
            .unwrap(),
        )
        .unwrap();
    let d1 = view.refresh(&engine).unwrap();
    assert!(d1.inserted_rows.is_empty());

    // Insert ground flag -> activates Alice!
    let t2 = engine.clock().tick(2);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("f1"),
                k_flag,
                AssertionOp::Assert,
                t2,
                actor,
            )
            .bind(RoleId::from_label("key"), Atom::utf8("beta"))
            .bind(r_status, Atom::utf8("on"))
            .build()
            .unwrap(),
        )
        .unwrap();
    let d2 = view.refresh(&engine).unwrap();
    assert_eq!(d2.inserted_rows, vec![vec![Atom::utf8("Alice")]]);

    // Full WCOJ query matches view.
    let QueryResult::Rows { rows, .. } = QueryEngine::execute(&engine, aql).unwrap() else {
        panic!("expected rows");
    };
    assert_eq!(rows, vec![vec![Atom::utf8("Alice")]]);

    // Second matching flag multiplies ground pattern count to 2 in both WCOJ and view!
    let t3 = engine.clock().tick(3);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("f2"),
                k_flag,
                AssertionOp::Assert,
                t3,
                actor,
            )
            .bind(RoleId::from_label("key"), Atom::utf8("gamma"))
            .bind(r_status, Atom::utf8("on"))
            .build()
            .unwrap(),
        )
        .unwrap();
    view.refresh(&engine).unwrap();
    assert_eq!(view.zset().get(&vec![Atom::utf8("Alice")]), Some(&2));
    let QueryResult::Rows { rows: rows2, .. } = QueryEngine::execute(&engine, aql).unwrap() else {
        panic!("expected rows");
    };
    assert_eq!(rows2.len(), 2);

    // Supersede flag f1 to "off" -> drops multiplicity back to 1.
    let t4 = engine.clock().tick(4);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("f1-off"),
                k_flag,
                AssertionOp::Assert,
                t4,
                actor,
            )
            .bind(RoleId::from_label("key"), Atom::utf8("beta"))
            .bind(r_status, Atom::utf8("off"))
            .supersedes([AssertionId::from_label("f1")])
            .build()
            .unwrap(),
        )
        .unwrap();
    view.refresh(&engine).unwrap();
    assert_eq!(view.zset().get(&vec![Atom::utf8("Alice")]), Some(&1));
}

#[test]
fn incremental_view_resyncs_correctly_after_index_rebuild_and_checkpoint() {
    let mut engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:view-resync")),
    )
    .unwrap();
    let main = engine.main_frame();
    let k = KindId::from_label("item");
    let r_sub = RoleId::from_label("subject");
    let r_val = RoleId::from_label("val");
    let actor = Identity::from_label("actor:v");

    let t1 = engine.clock().tick(1);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("i1"),
                k,
                AssertionOp::Assert,
                t1,
                actor,
            )
            .bind(r_sub, Atom::utf8("a"))
            .bind(r_val, Atom::int64(1))
            .build()
            .unwrap(),
        )
        .unwrap();

    let aql = r#"FIND ?s, ?v WHERE (kind: "item", subject: ?s, val: ?v)"#;
    let mut view = IncrementalView::create(&engine, aql).unwrap();
    assert_eq!(view.rows().len(), 1);

    // Save checkpoint BEFORE schema rebuild + new insert.
    let ckpt = view.encode_checkpoint().unwrap();

    // Force index rebuild (reassigns SeqIds & bumps generation).
    engine.register_slot_key(k, SlotKeySpec::roles([r_sub]));

    let t2 = engine.clock().tick(2);
    engine
        .append(
            main,
            Assertion::builder(
                AssertionId::from_label("i2"),
                k,
                AssertionOp::Assert,
                t2,
                actor,
            )
            .bind(r_sub, Atom::utf8("b"))
            .bind(r_val, Atom::int64(2))
            .build()
            .unwrap(),
        )
        .unwrap();

    // Both live view and checkpoint-reloaded view must reconcile accurately without double-inserts!
    view.refresh(&engine).unwrap();
    assert_eq!(view.rows().len(), 2);
    assert_eq!(view.zset().values().copied().sum::<i64>(), 2);

    let mut restored = IncrementalView::decode_checkpoint(&ckpt).unwrap();
    restored.refresh(&engine).unwrap();
    assert_eq!(restored.rows(), view.rows());
    assert_eq!(restored.zset(), view.zset());
}

#[test]
fn decode_checkpoint_rejects_oversized_var_order_count() {
    let mut body = ByteWriter::new();
    body.write_bytes(&VIEW_CHECKPOINT_MAGIC);
    body.write_u16_le(VIEW_CHECKPOINT_VERSION);
    body.write_identity(FrameId::from_label("frame:main").as_identity());
    let aql = br#"FIND ?x WHERE (kind: "k", subject: ?x)"#;
    body.write_u32_le(aql.len() as u32);
    body.write_bytes(aql);
    body.write_u32_le(u32::MAX); // absurd var_order length
    let payload = body.into_bytes();
    let crc = crc32c(&payload);
    let mut full = payload;
    full.extend_from_slice(&crc.to_le_bytes());
    assert!(IncrementalView::decode_checkpoint(&full).is_err());
}

#[test]
fn incremental_view_rejects_order_limit_and_reconciles_across_reopen() {
    let dir = std::env::temp_dir().join(format!(
        "axiom-view-reopen-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db_id = Identity::from_label("db:view-reopen");
    let aql = r#"FIND ?s, ?v WHERE (kind: "item", subject: ?s, val: ?v)"#;
    let mut view;
    {
        let mut eng = AxiomEngine::open_path(&dir, EngineConfig::new(db_id)).unwrap();
        let main = eng.main_frame();
        assert!(
            IncrementalView::create(
                &eng,
                r#"FIND ?s WHERE (kind: "item", subject: ?s) ORDER BY ?s"#
            )
            .is_err()
        );
        assert!(
            IncrementalView::create(&eng, r#"FIND ?s WHERE (kind: "item", subject: ?s) LIMIT 1"#)
                .is_err()
        );
        let t1 = eng.clock().tick(1);
        eng.append(
            main,
            Assertion::builder(
                AssertionId::from_label("vr1"),
                KindId::from_label("item"),
                AssertionOp::Assert,
                t1,
                Identity::from_label("actor:vr"),
            )
            .bind(RoleId::from_label("subject"), Atom::utf8("a"))
            .bind(RoleId::from_label("val"), Atom::int64(10))
            .build()
            .unwrap(),
        )
        .unwrap();
        view = IncrementalView::create(&eng, aql).unwrap();
    }
    // Reopen fresh engine (generation resets to 1, instance_id MUST differ!).
    {
        let mut eng = AxiomEngine::open_path(&dir, EngineConfig::new(db_id)).unwrap();
        let main = eng.main_frame();
        let t2 = eng.clock().tick(2);
        eng.append(
            main,
            Assertion::builder(
                AssertionId::from_label("vr2"),
                KindId::from_label("item"),
                AssertionOp::Assert,
                t2,
                Identity::from_label("actor:vr"),
            )
            .bind(RoleId::from_label("subject"), Atom::utf8("b"))
            .bind(RoleId::from_label("val"), Atom::int64(20))
            .build()
            .unwrap(),
        )
        .unwrap();
        view.refresh(&eng).unwrap();
        assert_eq!(view.rows().len(), 2);
        assert_eq!(view.zset().values().copied().sum::<i64>(), 2);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
