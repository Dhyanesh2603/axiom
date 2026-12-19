//! `axiom bench [--count <n>] [--mode mem|os]` — baseline v1 throughput & latency benchmarks.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, Identity, KindId, RoleId, SlotKeySpec,
};
use axiom_engine::{AxiomEngine, EngineConfig};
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

    println!("=== Axiom v1 Baseline Benchmarks ({mode_name}, count={count}) ===");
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
        "  fork (O(1) branch) : {:>6} ops in {:>8.2} ms ({:>10.0} ops/s, {:>8.1} us/op)",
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
