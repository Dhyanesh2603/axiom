//! `axiom bench [--count <n>] [--mode mem|os]` — Axiom throughput & latency benchmarks.

use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axiom_cluster::{ReplicaNode, sync_frame_over_tcp, sync_frames};
use axiom_concurrency::ConcurrentAxiom;
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, FrameStack, Identity, KindId, RoleId,
    SlotKeySpec,
};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_index::DistanceMetric;
use axiom_net::{AxiomClient, AxiomServer};
use axiom_query::{IncrementalAggView, IncrementalView, QueryEngine};
use axiom_storage::{MemVfs, OsVfs, Vfs, segment_filename};

pub fn run_bench(count: usize, use_os_vfs: bool) -> Result<(), String> {
    if count == 0 {
        return Err("--count must be > 0".to_owned());
    }

    if use_os_vfs {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("axiom-bench-{nonce}"));
        let vfs = OsVfs::open(&dir).map_err(|e| format!("open OsVfs: {e}"))?;
        let res = run_bench_with_vfs(vfs, "OsVfs", count);
        let _ = std::fs::remove_dir_all(&dir);
        res
    } else {
        run_bench_with_vfs(MemVfs::new(), "MemVfs", count)
    }
}

fn run_bench_with_vfs<V: Vfs>(vfs: V, mode_name: &str, count: usize) -> Result<(), String> {
    let db_id = Identity::from_label("db:axiom-v1-bench");
    let config = EngineConfig::new(db_id);
    let mut engine = AxiomEngine::open(vfs.clone(), config.clone())
        .map_err(|e| format!("bench open failed: {e}"))?;

    let k_attr = KindId::from_label("bench:attr");
    let k_edge = KindId::from_label("bench:edge");
    let r_subject = RoleId::from_label("subject");
    let r_value = RoleId::from_label("value");
    let r_parent = RoleId::from_label("parent");
    let r_child = RoleId::from_label("child");
    let actor = Identity::from_label("actor:bench");
    engine.register_slot_key(k_edge, SlotKeySpec::roles([r_parent, r_child]));
    let main = engine.main_frame();

    // 1. Single-assertion durable appends.
    let single_count = count.min(500);
    let t0 = Instant::now();
    for i in 0..single_count {
        let ts = engine.clock().tick(1_000 + i as u64);
        let a = Assertion::builder(
            AssertionId::from_u128((i + 1) as u128),
            k_attr,
            AssertionOp::Assert,
            ts,
            actor,
        )
        .bind(
            r_subject,
            Atom::reference(Identity::from_u128((i + 1) as u128)),
        )
        .bind(r_value, Atom::utf8(format!("val-{i}")))
        .build()
        .map_err(|e| e.to_string())?;
        engine.append(main, a).map_err(|e| e.to_string())?;
    }
    let single_elapsed = t0.elapsed();

    // 2. Batched durable appends (100 assertions per WAL sync).
    let mut next_id = single_count + 1;
    let batch_start = Instant::now();
    let mut batch_written = 0usize;
    while batch_written < count {
        let this_batch = (count - batch_written).min(100);
        let mut items = Vec::with_capacity(this_batch);
        for j in 0..this_batch {
            let id_num = (next_id + j) as u128;
            let ts = engine.clock().tick(2_000 + id_num as u64);
            let a = Assertion::builder(
                AssertionId::from_u128(id_num),
                k_edge,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(
                r_parent,
                Atom::reference(Identity::from_u128((id_num % 100) + 1)),
            )
            .bind(
                r_child,
                Atom::reference(Identity::from_u128(id_num + 10_000)),
            )
            .build()
            .map_err(|e| e.to_string())?;
            items.push(a);
        }
        engine
            .append_batch(main, &items)
            .map_err(|e| e.to_string())?;
        next_id += this_batch;
        batch_written += this_batch;
    }
    let batch_elapsed = batch_start.elapsed();
    let total_assertions = single_count + batch_written;

    // 3. Seal immutable .axseg segment.
    let seal_start = Instant::now();
    let seg_id = engine
        .seal_segment()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "expected segment to seal".to_owned())?;
    let seal_elapsed = seal_start.elapsed();
    let seg_bytes = vfs
        .read_all(&segment_filename(seg_id))
        .map_err(|e| e.to_string())?
        .len();

    // 4. Cold reopen + full multi-axis index rebuild.
    drop(engine);
    let reopen_start = Instant::now();
    let mut engine = AxiomEngine::open(vfs, config).map_err(|e| e.to_string())?;
    let reopen_elapsed = reopen_start.elapsed();
    engine.register_slot_key(k_edge, SlotKeySpec::roles([r_parent, r_child]));

    // 5. O(1) forks.
    let fork_count = 1_000usize;
    let fork_start = Instant::now();
    let mut last_fork = main;
    for i in 0..fork_count {
        let fid = FrameId::from_label(&format!("bench:fork:{i}"));
        engine.fork(main, fid).map_err(|e| e.to_string())?;
        last_fork = fid;
    }
    let fork_elapsed = fork_start.elapsed();

    // 6. Indexed document projections.
    let doc_probes = 500usize;
    let doc_start = Instant::now();
    for i in 0..doc_probes {
        let target = Identity::from_u128(((i % single_count) + 1) as u128);
        let _ = engine
            .project_document(main, target)
            .map_err(|e| e.to_string())?;
    }
    let doc_elapsed = doc_start.elapsed();

    // 7. Indexed hypergraph neighborhood probes.
    let hg_probes = 500usize;
    let hg_start = Instant::now();
    for i in 0..hg_probes {
        let parent = Atom::reference(Identity::from_u128(((i % 100) + 1) as u128));
        let _ = engine
            .project_hypergraph(main, r_parent, &parent)
            .map_err(|e| e.to_string())?;
    }
    let hg_elapsed = hg_start.elapsed();

    // 8. Frame diff (with 1 edit on last_fork).
    let ts_edit = engine.clock().tick(99_999);
    let edit = Assertion::builder(
        AssertionId::from_u128((next_id + 1) as u128),
        k_attr,
        AssertionOp::Assert,
        ts_edit,
        actor,
    )
    .bind(r_subject, Atom::reference(Identity::from_u128(1)))
    .bind(r_value, Atom::utf8("forked-val"))
    .supersede(AssertionId::from_u128(1))
    .build()
    .map_err(|e| e.to_string())?;
    engine.append(last_fork, edit).map_err(|e| e.to_string())?;
    let diff_start = Instant::now();
    let diff = engine.diff(main, last_fork).map_err(|e| e.to_string())?;
    let diff_elapsed = diff_start.elapsed();

    // 9. Multi-layer FrameStack document projection (3 layers: main ⊕ tenant ⊕ last_fork).
    let tenant = FrameId::from_label("bench:tenant-overlay");
    engine.fork(main, tenant).map_err(|e| e.to_string())?;
    let ts_ten = engine.clock().tick(100_001);
    let tenant_edit = Assertion::builder(
        AssertionId::from_u128((next_id + 2) as u128),
        k_attr,
        AssertionOp::Assert,
        ts_ten,
        actor,
    )
    .bind(r_subject, Atom::reference(Identity::from_u128(2)))
    .bind(r_value, Atom::utf8("tenant-val"))
    .supersede(AssertionId::from_u128(2))
    .build()
    .map_err(|e| e.to_string())?;
    engine
        .append(tenant, tenant_edit)
        .map_err(|e| e.to_string())?;
    let stack = FrameStack::new(main).push(tenant).push(last_fork);
    let stack_probes = 500usize;
    let stack_start = Instant::now();
    for i in 0..stack_probes {
        let target = Identity::from_u128(((i % single_count) + 1) as u128);
        let _ = engine
            .project_stack_document(&stack, target, None)
            .map_err(|e| e.to_string())?;
    }
    let stack_elapsed = stack_start.elapsed();

    // 10. Single-thread ephemeral-frame Transaction commits (200 txs).
    let tx_db = ConcurrentAxiom::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v3-tx-bench")),
    )
    .map_err(|e| e.to_string())?;
    let tx_main = tx_db.main_frame();
    let tx_count = 200usize;
    let tx_start = Instant::now();
    for i in 0..tx_count {
        let mut tx = tx_db.begin_tx(tx_main, actor).map_err(|e| e.to_string())?;
        let ts = tx.next_timestamp(10_000 + i as u64);
        let a = Assertion::builder(
            AssertionId::from_u128(100_000 + i as u128),
            k_attr,
            AssertionOp::Assert,
            ts,
            actor,
        )
        .bind(
            r_subject,
            Atom::reference(Identity::from_u128(100_000 + i as u128)),
        )
        .bind(r_value, Atom::utf8("tx-val"))
        .build()
        .map_err(|e| e.to_string())?;
        tx.stage(a).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    let tx_elapsed = tx_start.elapsed();

    // 11. Multi-threaded leader-follower group-commit wave (4 threads x 50 txs = 200 txs).
    let mt_db = ConcurrentAxiom::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v3-mt-bench")),
    )
    .map_err(|e| e.to_string())?;
    let mt_main = mt_db.main_frame();
    let threads = 4usize;
    let per_thread = 50usize;
    let mt_start = Instant::now();
    let mut handles = Vec::with_capacity(threads);
    for t in 0..threads {
        let hdb = mt_db.clone();
        handles.push(thread::spawn(move || -> Result<(), String> {
            for j in 0..per_thread {
                let mut tx = hdb.begin_tx(mt_main, actor).map_err(|e| e.to_string())?;
                let id_num = (200_000 + t * 1_000 + j) as u128;
                let ts = tx.next_timestamp(20_000 + (t as u64) * 100 + j as u64);
                let a = Assertion::builder(
                    AssertionId::from_u128(id_num),
                    k_attr,
                    AssertionOp::Assert,
                    ts,
                    actor,
                )
                .bind(r_subject, Atom::reference(Identity::from_u128(id_num)))
                .bind(r_value, Atom::utf8("mt-val"))
                .build()
                .map_err(|e| e.to_string())?;
                tx.stage(a).map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            }
            Ok(())
        }));
    }
    for h in handles {
        h.join().map_err(|_| "bench thread panicked".to_owned())??;
    }
    let mt_elapsed = mt_start.elapsed();
    let mt_stats = mt_db.group_commit_stats();

    // 12–14. v4 Query benchmarks (WCOJ triangle, vectorized aggregate, incremental view refresh).
    let mut q_engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v4-query-bench")),
    )
    .map_err(|e| e.to_string())?;
    let q_main = q_engine.main_frame();
    let k_qedge = KindId::from_label("q:edge");
    let k_qscore = KindId::from_label("q:score");
    q_engine.register_slot_key(k_qedge, SlotKeySpec::roles([r_parent, r_child]));
    let mut edge_batch = Vec::with_capacity(200);
    for i in 0..200i64 {
        let p = i % 50;
        let step = 1 + (i / 50);
        let c = (p + step) % 50;
        let ts = q_engine.clock().tick(1_000 + i as u64);
        edge_batch.push(
            Assertion::builder(
                AssertionId::from_u128(300_000 + i as u128),
                k_qedge,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(r_parent, Atom::int64(p))
            .bind(r_child, Atom::int64(c))
            .build()
            .map_err(|e| e.to_string())?,
        );
    }
    q_engine
        .append_batch(q_main, &edge_batch)
        .map_err(|e| e.to_string())?;
    let mut score_batch = Vec::with_capacity(300);
    for i in 0..300i64 {
        let ts = q_engine.clock().tick(2_000 + i as u64);
        score_batch.push(
            Assertion::builder(
                AssertionId::from_u128(400_000 + i as u128),
                k_qscore,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(
                r_subject,
                Atom::reference(Identity::from_u128(400_000 + i as u128)),
            )
            .bind(r_value, Atom::int64(i % 100))
            .build()
            .map_err(|e| e.to_string())?,
        );
    }
    q_engine
        .append_batch(q_main, &score_batch)
        .map_err(|e| e.to_string())?;

    let tri_aql = r#"
        FIND ?a, ?b, ?c IN "main"
        WHERE
          (kind: "q:edge", parent: ?a, child: ?b),
          (kind: "q:edge", parent: ?b, child: ?c),
          (kind: "q:edge", parent: ?c, child: ?a)
    "#;
    let wcoj_runs = 100usize;
    let wcoj_start = Instant::now();
    for _ in 0..wcoj_runs {
        let _ = QueryEngine::execute(&q_engine, tri_aql).map_err(|e| e.to_string())?;
    }
    let wcoj_elapsed = wcoj_start.elapsed();

    let agg_aql = r#"
        FIND COUNT(?u), SUM(?s) IN "main"
        WHERE (kind: "q:score", subject: ?u, value: ?s)
        FILTER ?s >= 50
    "#;
    let agg_runs = 100usize;
    let agg_start = Instant::now();
    for _ in 0..agg_runs {
        let _ = QueryEngine::execute(&q_engine, agg_aql).map_err(|e| e.to_string())?;
    }
    let agg_elapsed = agg_start.elapsed();

    let mut inc_view = IncrementalView::create(&q_engine, tri_aql).map_err(|e| e.to_string())?;
    let refresh_runs = 100usize;
    let refresh_start = Instant::now();
    for i in 0..refresh_runs {
        let ts = q_engine.clock().tick(5_000 + i as u64);
        let a = Assertion::builder(
            AssertionId::from_u128(500_000 + i as u128),
            k_qedge,
            AssertionOp::Assert,
            ts,
            actor,
        )
        .bind(r_parent, Atom::int64(100 + i as i64))
        .bind(r_child, Atom::int64(101 + i as i64))
        .build()
        .map_err(|e| e.to_string())?;
        q_engine.append(q_main, a).map_err(|e| e.to_string())?;
        let _ = inc_view.refresh(&q_engine).map_err(|e| e.to_string())?;
    }
    let refresh_elapsed = refresh_start.elapsed();

    // 15. v5 Frame-aware VectorIndex ANN top-10 search (500 32-dim embeddings).
    let mut vec_engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v5-vec-bench")),
    )
    .map_err(|e| e.to_string())?;
    let v_main = vec_engine.main_frame();
    let k_emb = KindId::from_label("bench:emb");
    let r_vec = RoleId::from_label("vec");
    let mut vec_batch = Vec::with_capacity(500);
    for i in 0..500u64 {
        let mut emb = vec![0.0f32; 32];
        for (d, slot) in emb.iter_mut().enumerate() {
            *slot = (((i.wrapping_mul(31).wrapping_add(d as u64 * 17)) % 100) as f32) / 100.0;
        }
        let ts = vec_engine.clock().tick(1_000 + i);
        vec_batch.push(
            Assertion::builder(
                AssertionId::from_u128(600_000 + i as u128),
                k_emb,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(
                r_subject,
                Atom::reference(Identity::from_u128(600_000 + i as u128)),
            )
            .bind(r_vec, Atom::vec_f32(emb))
            .build()
            .map_err(|e| e.to_string())?,
        );
    }
    vec_engine
        .append_batch(v_main, &vec_batch)
        .map_err(|e| e.to_string())?;
    let q_vec: Vec<f32> = (0..32).map(|d| (d as f32) / 32.0).collect();
    let ann_runs = 100usize;
    let ann_start = Instant::now();
    for _ in 0..ann_runs {
        let _ = vec_engine
            .project_nearest(v_main, k_emb, r_vec, &q_vec, 10, DistanceMetric::Cosine)
            .map_err(|e| e.to_string())?;
    }
    let ann_elapsed = ann_start.elapsed();

    // 16. v5 Loopback TCP AXNP wire AQL roundtrips.
    let net_db = ConcurrentAxiom::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v5-net-bench")),
    )
    .map_err(|e| e.to_string())?;
    let mut server = AxiomServer::bind("127.0.0.1:0", net_db).map_err(|e| e.to_string())?;
    let mut client = AxiomClient::connect(server.local_addr()).map_err(|e| e.to_string())?;
    let wire_runs = 100usize;
    let wire_start = Instant::now();
    for _ in 0..wire_runs {
        let _ = client
            .query_aql(r#"FIND ?s IN "main" WHERE (kind: "q:none", subject: ?s)"#)
            .map_err(|e| e.to_string())?;
    }
    let wire_elapsed = wire_start.elapsed();
    drop(client);
    server.shutdown();

    // 17. v5 Merkle-DAG anti-entropy replica sync (50 single-assertion delta rounds).
    let rep_db_id = Identity::from_label("db:axiom-v5-sync-bench");
    let mut r_src = ReplicaNode::new(
        1,
        AxiomEngine::open(MemVfs::new(), EngineConfig::new(rep_db_id).with_node_id(1))
            .map_err(|e| e.to_string())?,
    );
    let mut r_dst = ReplicaNode::new(
        2,
        AxiomEngine::open(MemVfs::new(), EngineConfig::new(rep_db_id).with_node_id(2))
            .map_err(|e| e.to_string())?,
    );
    let r_main = r_src.engine.main_frame();
    let sync_runs = 50usize;
    let sync_start = Instant::now();
    for i in 0..sync_runs {
        let ts = r_src.engine.clock().tick(10_000 + i as u64);
        let a = Assertion::builder(
            AssertionId::from_u128(700_000 + i as u128),
            k_attr,
            AssertionOp::Assert,
            ts,
            actor,
        )
        .bind(
            r_subject,
            Atom::reference(Identity::from_u128(700_000 + i as u128)),
        )
        .bind(r_value, Atom::int64(i as i64))
        .build()
        .map_err(|e| e.to_string())?;
        r_src.engine.append(r_main, a).map_err(|e| e.to_string())?;
        let _ = sync_frames(&mut r_dst, &r_src, r_main).map_err(|e| e.to_string())?;
    }
    let sync_elapsed = sync_start.elapsed();

    // 18. v6 Causal RGA ordered sequence edits (200 insert/delete/project ops on MemVfs).
    let mut seq_engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v6-seq-bench")),
    )
    .map_err(|e| e.to_string())?;
    let seq_main = seq_engine.main_frame();
    let seq_id = Identity::from_label("seq:bench");
    let seq_ops = 200usize;
    let seq_start = Instant::now();
    let mut last_elem = None;
    for i in 0..seq_ops {
        let elem = seq_engine
            .seq_insert_after(seq_main, seq_id, last_elem, Atom::int64(i as i64), actor)
            .map_err(|e| e.to_string())?;
        if i % 10 == 9 {
            seq_engine
                .seq_delete(seq_main, elem, actor)
                .map_err(|e| e.to_string())?;
        }
        last_elem = Some(elem);
    }
    let _ = seq_engine
        .project_sequence(seq_main, seq_id)
        .map_err(|e| e.to_string())?;
    let seq_elapsed = seq_start.elapsed();

    // 19. v6 `.axblob` CAS put + get (20 x 128 KiB verified roundtrips on MemVfs).
    let blob_engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v6-blob-bench")),
    )
    .map_err(|e| e.to_string())?;
    let blob_runs = 20usize;
    let blob_payload_len = 128 * 1024usize;
    let mut blob_buf = vec![0x5Au8; blob_payload_len];
    let blob_start = Instant::now();
    for i in 0..blob_runs {
        blob_buf[0] = i as u8;
        let bref = blob_engine.put_blob(&blob_buf).map_err(|e| e.to_string())?;
        let got = blob_engine.get_blob(&bref).map_err(|e| e.to_string())?;
        assert_eq!(got.len(), blob_payload_len);
    }
    let blob_elapsed = blob_start.elapsed();

    // 20. v6 Multi-segment merge compaction (4 x 50 assertions -> 1 unified `.axseg` v2).
    let mut cmp_engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v6-compact-bench")),
    )
    .map_err(|e| e.to_string())?;
    let cmp_main = cmp_engine.main_frame();
    for seg in 0..4u64 {
        for i in 0..50u64 {
            let idx = seg * 50 + i;
            let ts = cmp_engine.clock().tick(20_000 + idx);
            let a = Assertion::builder(
                AssertionId::from_u128(900_000 + idx as u128),
                k_attr,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(
                r_subject,
                Atom::reference(Identity::from_u128(900_000 + idx as u128)),
            )
            .bind(
                r_value,
                Atom::utf8(format!("compact-entry-{idx:04}-shared-archetype")),
            )
            .build()
            .map_err(|e| e.to_string())?;
            cmp_engine.append(cmp_main, a).map_err(|e| e.to_string())?;
        }
        cmp_engine.seal_segment().map_err(|e| e.to_string())?;
    }
    let cmp_start = Instant::now();
    let cmp_report = cmp_engine.compact_segments().map_err(|e| e.to_string())?;
    let cmp_elapsed = cmp_start.elapsed();

    // 21. v1.0 AQL GROUP BY + COUNT + AVG (100 runs over 120 sales across 4 departments).
    let mut gb_engine = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:axiom-v1-groupby-bench")),
    )
    .map_err(|e| e.to_string())?;
    let gb_main = gb_engine.main_frame();
    let k_sale = KindId::from_label("bench:sale");
    let r_dept = RoleId::from_label("dept");
    let r_amount = RoleId::from_label("amount");
    let depts = ["books", "games", "music", "tech"];
    for i in 0..120u64 {
        let ts = gb_engine.clock().tick(30_000 + i);
        let a = Assertion::builder(
            AssertionId::from_u128(1_100_000 + i as u128),
            k_sale,
            AssertionOp::Assert,
            ts,
            actor,
        )
        .bind(
            r_subject,
            Atom::reference(Identity::from_u128(1_100_000 + i as u128)),
        )
        .bind(r_dept, Atom::utf8(depts[(i % 4) as usize]))
        .bind(r_amount, Atom::int64(((i * 13) % 200 + 10) as i64))
        .build()
        .map_err(|e| e.to_string())?;
        gb_engine.append(gb_main, a).map_err(|e| e.to_string())?;
    }
    let gb_aql = r#"FIND ?d, COUNT(?s), AVG(?a) IN "main" WHERE (kind: "bench:sale", subject: ?s, dept: ?d, amount: ?a) GROUP BY ?d ORDER BY ?d ASC"#;
    let gb_runs = 100usize;
    let gb_start = Instant::now();
    for _ in 0..gb_runs {
        let _ = QueryEngine::execute(&gb_engine, gb_aql).map_err(|e| e.to_string())?;
    }
    let gb_elapsed = gb_start.elapsed();

    // 22. v1.0 `.axview` binary checkpoint encode + CRC32C-verified decode (20 roundtrips).
    let view_for_ckpt = IncrementalView::create(
        &gb_engine,
        r#"FIND ?s, ?d IN "main" WHERE (kind: "bench:sale", subject: ?s, dept: ?d)"#,
    )
    .map_err(|e| e.to_string())?;
    let ckpt_runs = 20usize;
    let mut ckpt_bytes = 0usize;
    let ckpt_start = Instant::now();
    for _ in 0..ckpt_runs {
        let encoded = view_for_ckpt
            .encode_checkpoint()
            .map_err(|e| e.to_string())?;
        ckpt_bytes = encoded.len();
        let restored = IncrementalView::decode_checkpoint(&encoded).map_err(|e| e.to_string())?;
        assert_eq!(restored.rows().len(), 120);
    }
    let ckpt_elapsed = ckpt_start.elapsed();

    // 23. v1.0 Live TCP Merkle-DAG anti-entropy sync (20 delta rounds over loopback AXNP).
    let tcp_sync_db = Identity::from_label("db:axiom-v1-tcp-sync-bench");
    let tcp_src = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(tcp_sync_db).with_node_id(1),
    )
    .map_err(|e| e.to_string())?;
    let tcp_main = tcp_src.main_frame();
    let tcp_src_shared = ConcurrentAxiom::from_engine(tcp_src);
    let mut tcp_server =
        AxiomServer::bind("127.0.0.1:0", tcp_src_shared.clone()).map_err(|e| e.to_string())?;
    let tcp_addr = tcp_server.local_addr();
    let mut tcp_dst = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(tcp_sync_db).with_node_id(2),
    )
    .map_err(|e| e.to_string())?;
    let tcp_sync_runs = 20usize;
    let tcp_sync_start = Instant::now();
    for i in 0..tcp_sync_runs {
        tcp_src_shared
            .write(|eng| {
                let ts = eng.clock().tick(40_000 + i as u64);
                let a = Assertion::builder(
                    AssertionId::from_u128(1_500_000 + i as u128),
                    k_attr,
                    AssertionOp::Assert,
                    ts,
                    actor,
                )
                .bind(
                    r_subject,
                    Atom::reference(Identity::from_u128(1_500_000 + i as u128)),
                )
                .bind(r_value, Atom::int64(i as i64))
                .build()
                .map_err(axiom_engine::EngineError::Core)?;
                eng.append(tcp_main, a)
            })
            .map_err(|e| e.to_string())?;
        let _ = sync_frame_over_tcp(&mut tcp_dst, tcp_addr, tcp_main)?;
    }
    let tcp_sync_elapsed = tcp_sync_start.elapsed();
    tcp_server.shutdown();

    // 24. v1.1 Incremental Z-set grouped aggregate refresh (COUNT/SUM/AVG/MIN/MAX).
    let agg_v_db = Identity::from_label("db:axiom-v11-diff-agg");
    let mut agg_v_eng =
        AxiomEngine::open(MemVfs::new(), EngineConfig::new(agg_v_db)).map_err(|e| e.to_string())?;
    let av_main = agg_v_eng.main_frame();
    let k_sale = KindId::from_label("sale");
    let r_dept = RoleId::from_label("dept");
    let r_amt = RoleId::from_label("amount");
    agg_v_eng.register_slot_key(k_sale, SlotKeySpec::UniquePerAssertion);
    for i in 0..200u128 {
        let ts = agg_v_eng.clock().tick(50_000 + i as u64);
        let dept = match i % 4 {
            0 => "books",
            1 => "games",
            2 => "music",
            _ => "films",
        };
        let a = Assertion::builder(
            AssertionId::from_u128(2_000_000 + i),
            k_sale,
            AssertionOp::Assert,
            ts,
            actor,
        )
        .bind(r_dept, Atom::utf8(dept))
        .bind(r_amt, Atom::int64((i as i64 % 50) + 1))
        .build()
        .map_err(|e| e.to_string())?;
        agg_v_eng.append(av_main, a).map_err(|e| e.to_string())?;
    }
    let agg_v_aql = r#"FIND ?d, COUNT(?a), SUM(?a), AVG(?a), MIN(?a), MAX(?a) IN "main" WHERE (kind: "sale", dept: ?d, amount: ?a) GROUP BY ?d"#;
    let mut agg_view =
        IncrementalAggView::create(&agg_v_eng, agg_v_aql).map_err(|e| e.to_string())?;
    let agg_ref_runs = 50usize;
    let agg_ref_start = Instant::now();
    for i in 0..agg_ref_runs {
        let ts = agg_v_eng.clock().tick(51_000 + i as u64);
        let a = Assertion::builder(
            AssertionId::from_u128(2_100_000 + i as u128),
            k_sale,
            AssertionOp::Assert,
            ts,
            actor,
        )
        .bind(r_dept, Atom::utf8("books"))
        .bind(r_amt, Atom::int64(10 + (i as i64)))
        .build()
        .map_err(|e| e.to_string())?;
        agg_v_eng.append(av_main, a).map_err(|e| e.to_string())?;
        let _ = agg_view.refresh(&agg_v_eng).map_err(|e| e.to_string())?;
    }
    let agg_ref_elapsed = agg_ref_start.elapsed();

    // 25. v1.1 Pure-Rust HNSW vector ANN top-10 + measured recall@10 on 1000 x 32-d vectors.
    fn hnsw_rng(state: &mut u64) -> f32 {
        *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        ((z >> 40) as f32 / ((1u32 << 24) as f32)) * 2.0 - 1.0
    }
    let hnsw_dim = 32usize;
    let hnsw_n = 1_000usize;
    let k_emb = KindId::from_label("doc:emb");
    let r_vec = RoleId::from_label("vec");
    let mut hnsw_idx = axiom_index::VectorIndex::new();
    let mut hnsw_state = 0xCAFE_BABE_1234_5678u64;
    let mut hnsw_vecs: Vec<(AssertionId, Vec<f32>)> = Vec::with_capacity(hnsw_n);
    let mut hnsw_clock = axiom_core::HlcClock::new(1);
    let hnsw_build_start = Instant::now();
    for i in 0..hnsw_n {
        let v: Vec<f32> = (0..hnsw_dim).map(|_| hnsw_rng(&mut hnsw_state)).collect();
        let aid = AssertionId::from_u128(3_000_000 + i as u128);
        let vec_atom = Atom::Lit(axiom_core::Literal::VecF32(
            v.iter()
                .map(|&x| axiom_core::CanonicalF32::new(x))
                .collect(),
        ));
        let a = Assertion::builder(
            aid,
            k_emb,
            AssertionOp::Assert,
            hnsw_clock.tick(i as u64),
            actor,
        )
        .bind(
            r_subject,
            Atom::reference(Identity::from_u128(3_000_000 + i as u128)),
        )
        .bind(r_vec, vec_atom)
        .build()
        .map_err(|e| e.to_string())?;
        hnsw_idx.insert(&a, r_subject);
        hnsw_vecs.push((aid, v));
    }
    let hnsw_build_elapsed = hnsw_build_start.elapsed();
    let hnsw_queries = 25usize;
    let mut hnsw_hits = 0usize;
    let hnsw_q_start = Instant::now();
    for _ in 0..hnsw_queries {
        let q: Vec<f32> = (0..hnsw_dim).map(|_| hnsw_rng(&mut hnsw_state)).collect();
        let ann = hnsw_idx.search_filtered(k_emb, r_vec, &q, 10, DistanceMetric::Cosine, |_| true);
        let q_norm: f64 = q
            .iter()
            .map(|&x| f64::from(x) * f64::from(x))
            .sum::<f64>()
            .sqrt();
        let mut exact: Vec<(AssertionId, f64)> = hnsw_vecs
            .iter()
            .map(|(id, v)| {
                let dot: f64 = v
                    .iter()
                    .zip(&q)
                    .map(|(&a, &b)| f64::from(a) * f64::from(b))
                    .sum();
                let vn: f64 = v
                    .iter()
                    .map(|&x| f64::from(x) * f64::from(x))
                    .sum::<f64>()
                    .sqrt();
                (*id, dot / (vn * q_norm))
            })
            .collect();
        exact.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let top10: std::collections::BTreeSet<AssertionId> =
            exact.iter().take(10).map(|(id, _)| *id).collect();
        hnsw_hits += ann.iter().filter(|(id, _, _)| top10.contains(id)).count();
    }
    let hnsw_q_elapsed = hnsw_q_start.elapsed();
    let hnsw_recall = hnsw_hits as f64 / (hnsw_queries * 10) as f64;
    // Measure pure HNSW query latency without brute-force exact check.
    let hnsw_pure_runs = 100usize;
    let hnsw_pure_q: Vec<f32> = (0..hnsw_dim).map(|_| hnsw_rng(&mut hnsw_state)).collect();
    let hnsw_pure_start = Instant::now();
    for _ in 0..hnsw_pure_runs {
        let _ = hnsw_idx.search_filtered(
            k_emb,
            r_vec,
            &hnsw_pure_q,
            10,
            DistanceMetric::Cosine,
            |_| true,
        );
    }
    let hnsw_pure_elapsed = hnsw_pure_start.elapsed();
    let _ = hnsw_q_elapsed;

    // 26. v1.1 Recursive cycle-safe AQL REACH BFS over 200-node cyclic graph.
    let reach_db = Identity::from_label("db:axiom-v11-reach");
    let mut reach_eng =
        AxiomEngine::open(MemVfs::new(), EngineConfig::new(reach_db)).map_err(|e| e.to_string())?;
    let r_main = reach_eng.main_frame();
    reach_eng.register_slot_key(k_edge, SlotKeySpec::roles([r_parent, r_child]));
    for i in 0..200u128 {
        let ts = reach_eng.clock().tick(60_000 + i as u64);
        let a = Assertion::builder(
            AssertionId::from_u128(4_000_000 + i),
            k_edge,
            AssertionOp::Assert,
            ts,
            actor,
        )
        .bind(r_parent, Atom::int64(i as i64))
        .bind(r_child, Atom::int64(((i + 1) % 200) as i64))
        .build()
        .map_err(|e| e.to_string())?;
        reach_eng.append(r_main, a).map_err(|e| e.to_string())?;
    }
    let reach_aql = r#"REACH("bench:edge", "parent", "child", 0 IN "main" MAX 50)"#;
    let reach_runs = 50usize;
    let reach_start = Instant::now();
    for _ in 0..reach_runs {
        let _ = QueryEngine::execute(&reach_eng, reach_aql).map_err(|e| e.to_string())?;
    }
    let reach_elapsed = reach_start.elapsed();

    println!(
        "=== Axiom v{} Benchmarks ({mode_name}, count={count}) ===",
        env!("CARGO_PKG_VERSION")
    );
    println!(
        "  append (single)    : {:>6} ops in {:>8.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
        single_count,
        single_elapsed.as_secs_f64() * 1000.0,
        single_count as f64 / single_elapsed.as_secs_f64().max(1e-9),
        single_elapsed.as_secs_f64() * 1_000_000.0 / single_count as f64
    );
    println!(
        "  append_batch (100) : {:>6} ops in {:>8.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
        batch_written,
        batch_elapsed.as_secs_f64() * 1000.0,
        batch_written as f64 / batch_elapsed.as_secs_f64().max(1e-9),
        batch_elapsed.as_secs_f64() * 1_000_000.0 / batch_written as f64
    );
    println!(
        "  seal_segment       : {:>6} assertions in {:>8.2} ms ({} bytes, {:.1} bytes/assertion)",
        total_assertions,
        seal_elapsed.as_secs_f64() * 1000.0,
        seg_bytes,
        seg_bytes as f64 / total_assertions as f64
    );
    println!(
        "  reopen + rebuild   : {:>6} assertions in {:>8.2} ms ({:>10.0} assertions/s)",
        total_assertions,
        reopen_elapsed.as_secs_f64() * 1000.0,
        total_assertions as f64 / reopen_elapsed.as_secs_f64().max(1e-9)
    );
    println!(
        "  fork (WAL-light)   : {:>6} ops in {:>8.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
        fork_count,
        fork_elapsed.as_secs_f64() * 1000.0,
        fork_count as f64 / fork_elapsed.as_secs_f64().max(1e-9),
        fork_elapsed.as_secs_f64() * 1_000_000.0 / fork_count as f64
    );
    println!(
        "  project_document   : {:>6} ops in {:>8.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
        doc_probes,
        doc_elapsed.as_secs_f64() * 1000.0,
        doc_probes as f64 / doc_elapsed.as_secs_f64().max(1e-9),
        doc_elapsed.as_secs_f64() * 1_000_000.0 / doc_probes as f64
    );
    println!(
        "  project_hypergraph : {:>6} ops in {:>8.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
        hg_probes,
        hg_elapsed.as_secs_f64() * 1000.0,
        hg_probes as f64 / hg_elapsed.as_secs_f64().max(1e-9),
        hg_elapsed.as_secs_f64() * 1_000_000.0 / hg_probes as f64
    );
    println!(
        "  diff (1 delta)     : {:>6} added, {:>1} superseded in {:>8.2} us",
        diff.added.len(),
        diff.superseded.len(),
        diff_elapsed.as_secs_f64() * 1_000_000.0
    );
    println!(
        "  overlay_stack (3L) : {:>6} ops in {:>8.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
        stack_probes,
        stack_elapsed.as_secs_f64() * 1000.0,
        stack_probes as f64 / stack_elapsed.as_secs_f64().max(1e-9),
        stack_elapsed.as_secs_f64() * 1_000_000.0 / stack_probes as f64
    );
    println!(
        "  tx_commit (1T Mem) : {:>6} txs in {:>8.2} ms ({:>10.0} tx/s, {:>8.1} us/tx)",
        tx_count,
        tx_elapsed.as_secs_f64() * 1000.0,
        tx_count as f64 / tx_elapsed.as_secs_f64().max(1e-9),
        tx_elapsed.as_secs_f64() * 1_000_000.0 / tx_count as f64
    );
    println!(
        "  concurrent_tx (4T) : {:>6} txs in {:>8.2} ms ({:>10.0} tx/s, waves={}, fsyncs={}, max_wave={})",
        mt_stats.total_committed_txs,
        mt_elapsed.as_secs_f64() * 1000.0,
        mt_stats.total_committed_txs as f64 / mt_elapsed.as_secs_f64().max(1e-9),
        mt_stats.total_waves,
        mt_stats.total_fsyncs,
        mt_stats.max_wave_size
    );
    println!(
        "  wcoj_triangle      : {:>6} runs in {:>8.2} ms ({:>10.0} q/s, {:>8.1} us/q)",
        wcoj_runs,
        wcoj_elapsed.as_secs_f64() * 1000.0,
        wcoj_runs as f64 / wcoj_elapsed.as_secs_f64().max(1e-9),
        wcoj_elapsed.as_secs_f64() * 1_000_000.0 / wcoj_runs as f64
    );
    println!(
        "  vec_aggregate      : {:>6} runs in {:>8.2} ms ({:>10.0} q/s, {:>8.1} us/q)",
        agg_runs,
        agg_elapsed.as_secs_f64() * 1000.0,
        agg_runs as f64 / agg_elapsed.as_secs_f64().max(1e-9),
        agg_elapsed.as_secs_f64() * 1_000_000.0 / agg_runs as f64
    );
    println!(
        "  diff_view_refresh  : {:>6} deltas in {:>8.2} ms ({:>10.0} ref/s, {:>8.1} us/delta)",
        refresh_runs,
        refresh_elapsed.as_secs_f64() * 1000.0,
        refresh_runs as f64 / refresh_elapsed.as_secs_f64().max(1e-9),
        refresh_elapsed.as_secs_f64() * 1_000_000.0 / refresh_runs as f64
    );
    println!(
        "  vector_ann_top10   : {:>6} runs in {:>8.2} ms ({:>10.0} q/s, {:>8.1} us/q)",
        ann_runs,
        ann_elapsed.as_secs_f64() * 1000.0,
        ann_runs as f64 / ann_elapsed.as_secs_f64().max(1e-9),
        ann_elapsed.as_secs_f64() * 1_000_000.0 / ann_runs as f64
    );
    println!(
        "  tcp_wire_aql       : {:>6} rtt  in {:>8.2} ms ({:>10.0} rtt/s, {:>8.1} us/rtt)",
        wire_runs,
        wire_elapsed.as_secs_f64() * 1000.0,
        wire_runs as f64 / wire_elapsed.as_secs_f64().max(1e-9),
        wire_elapsed.as_secs_f64() * 1_000_000.0 / wire_runs as f64
    );
    println!(
        "  merkle_replica_sync: {:>6} rnds in {:>8.2} ms ({:>10.0} rnd/s, {:>8.1} us/rnd)",
        sync_runs,
        sync_elapsed.as_secs_f64() * 1000.0,
        sync_runs as f64 / sync_elapsed.as_secs_f64().max(1e-9),
        sync_elapsed.as_secs_f64() * 1_000_000.0 / sync_runs as f64
    );
    println!(
        "  sequence_rga_edit  : {:>6} ops  in {:>8.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
        seq_ops,
        seq_elapsed.as_secs_f64() * 1000.0,
        seq_ops as f64 / seq_elapsed.as_secs_f64().max(1e-9),
        seq_elapsed.as_secs_f64() * 1_000_000.0 / seq_ops as f64
    );
    println!(
        "  blob_cas_put_get   : {:>6} x128K in {:>7.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
        blob_runs,
        blob_elapsed.as_secs_f64() * 1000.0,
        blob_runs as f64 / blob_elapsed.as_secs_f64().max(1e-9),
        blob_elapsed.as_secs_f64() * 1_000_000.0 / blob_runs as f64
    );
    println!(
        "  segment_compact    : {}->{} segs in {:>7.2} ms ({}->{} bytes, {} assertions)",
        cmp_report.segments_before,
        cmp_report.segments_after,
        cmp_elapsed.as_secs_f64() * 1000.0,
        cmp_report.bytes_before,
        cmp_report.bytes_after,
        cmp_report.assertions_retained
    );
    println!(
        "  aql_group_by_avg   : {:>6} runs in {:>8.2} ms ({:>10.0} q/s, {:>8.1} us/q)",
        gb_runs,
        gb_elapsed.as_secs_f64() * 1000.0,
        gb_runs as f64 / gb_elapsed.as_secs_f64().max(1e-9),
        gb_elapsed.as_secs_f64() * 1_000_000.0 / gb_runs as f64
    );
    println!(
        "  view_checkpoint_rt : {:>6} rts  in {:>8.2} ms ({:>10.0} rt/s, {:>8.1} us/rt, {} B)",
        ckpt_runs,
        ckpt_elapsed.as_secs_f64() * 1000.0,
        ckpt_runs as f64 / ckpt_elapsed.as_secs_f64().max(1e-9),
        ckpt_elapsed.as_secs_f64() * 1_000_000.0 / ckpt_runs as f64,
        ckpt_bytes
    );
    println!(
        "  tcp_merkle_sync    : {:>6} rnds in {:>8.2} ms ({:>10.0} rnd/s, {:>8.1} us/rnd)",
        tcp_sync_runs,
        tcp_sync_elapsed.as_secs_f64() * 1000.0,
        tcp_sync_runs as f64 / tcp_sync_elapsed.as_secs_f64().max(1e-9),
        tcp_sync_elapsed.as_secs_f64() * 1_000_000.0 / tcp_sync_runs as f64
    );
    println!(
        "  diff_agg_refresh   : {:>6} deltas in {:>8.2} ms ({:>10.0} ref/s, {:>8.1} us/delta)",
        agg_ref_runs,
        agg_ref_elapsed.as_secs_f64() * 1000.0,
        agg_ref_runs as f64 / agg_ref_elapsed.as_secs_f64().max(1e-9),
        agg_ref_elapsed.as_secs_f64() * 1_000_000.0 / agg_ref_runs as f64
    );
    println!(
        "  hnsw_vector_ann_10 : {:>6} runs in {:>8.2} ms ({:>10.0} q/s, {:>8.1} us/q, build={:.1}ms, recall@10={:.3})",
        hnsw_pure_runs,
        hnsw_pure_elapsed.as_secs_f64() * 1000.0,
        hnsw_pure_runs as f64 / hnsw_pure_elapsed.as_secs_f64().max(1e-9),
        hnsw_pure_elapsed.as_secs_f64() * 1_000_000.0 / hnsw_pure_runs as f64,
        hnsw_build_elapsed.as_secs_f64() * 1000.0,
        hnsw_recall
    );
    println!(
        "  aql_reach_bfs      : {:>6} runs in {:>8.2} ms ({:>10.0} q/s, {:>8.1} us/q)",
        reach_runs,
        reach_elapsed.as_secs_f64() * 1000.0,
        reach_runs as f64 / reach_elapsed.as_secs_f64().max(1e-9),
        reach_elapsed.as_secs_f64() * 1_000_000.0 / reach_runs as f64
    );
    let strata = engine.dual_strata_stats();
    println!(
        "  dual_strata        : hot={} cold={} total={} live_frames={} pinned={}",
        strata.hot_active_assertions,
        strata.cold_historical_assertions,
        strata.total_assertions,
        strata.live_frames,
        strata.pinned_frames
    );

    Ok(())
}
