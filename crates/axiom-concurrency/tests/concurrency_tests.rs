use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use axiom_concurrency::{ConcurrentAxiom, EpochCollector};
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, AxiomError, Identity, KindId, LatticeOp, PolicyId,
    ResolutionPolicy, RoleId,
};
use axiom_engine::{AxiomEngine, EngineConfig, EngineError};
use axiom_storage::{MemVfs, Vfs, WAL_FILENAME};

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

struct DropCounter(Arc<AtomicUsize>);
impl Drop for DropCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn ebr_defers_reclamation_until_active_guards_drop() {
    let collector = EpochCollector::new();
    let dropped = Arc::new(AtomicUsize::new(0));

    let guard = collector.pin();
    collector.retire(DropCounter(Arc::clone(&dropped)));
    collector.retire(DropCounter(Arc::clone(&dropped)));
    assert_eq!(collector.try_reclaim(), 0);
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    assert_eq!(collector.stats().pending_retired, 2);
    assert_eq!(collector.stats().active_guards, 1);

    drop(guard);
    assert_eq!(collector.try_reclaim(), 2);
    assert_eq!(dropped.load(Ordering::SeqCst), 2);
    assert_eq!(collector.stats().pending_retired, 0);
    assert_eq!(collector.stats().total_reclaimed, 2);
}

#[test]
fn tx_ephemeral_read_your_own_writes_and_zero_io_abort() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m34-abort"));
    let db = ConcurrentAxiom::open(vfs.clone(), cfg).unwrap();
    let main = db.main_frame();
    let k_val = kind("kv:val");
    let r_sub = role("subject");
    let r_val = role("value");
    let e = id("Entity#1");

    let wal_before = vfs.read_all(WAL_FILENAME).unwrap().len();
    let mut tx = db.begin_tx(main, id("actor:tx")).unwrap();
    let ts = tx.next_timestamp(100);
    tx.stage(
        Assertion::builder(
            aid("staged-1"),
            k_val,
            AssertionOp::Assert,
            ts,
            id("actor:tx"),
        )
        .bind(r_sub, Atom::reference(e))
        .bind(r_val, Atom::utf8("ephemeral"))
        .build()
        .unwrap(),
    )
    .unwrap();

    // Visible inside the ephemeral tx, invisible to concurrent readers on Main.
    let tx_doc = db.project_tx_document(&tx, e).unwrap();
    assert_eq!(
        tx_doc.fields.get(&(k_val, r_val)).unwrap(),
        &vec![Atom::utf8("ephemeral")]
    );
    let main_doc = db.read(|eng| eng.project_document(main, e)).unwrap();
    assert!(main_doc.active_assertions.is_empty());

    // Zero-I/O abort.
    tx.abort();
    assert_eq!(vfs.read_all(WAL_FILENAME).unwrap().len(), wal_before);
    assert!(
        db.read(|eng| eng.project_document(main, e))
            .unwrap()
            .active_assertions
            .is_empty()
    );
}

#[test]
fn hybrid_causal_concurrency_strict_aborts_while_lattice_and_lww_converge() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m34-hybrid"));
    let db = ConcurrentAxiom::open(vfs, cfg).unwrap();
    let main = db.main_frame();
    let p_hyb = PolicyId::from_label("policy:hybrid");
    let k_strict = kind("hyb:strict");
    let k_sum = kind("hyb:sum");
    let k_lww = kind("hyb:lww");
    let r_sub = role("subject");
    let r_val = role("value");
    let e = id("Account#1");

    db.write(|eng| {
        eng.define_policy(p_hyb, ResolutionPolicy::Strict);
        eng.set_kind_policy(p_hyb, k_sum, ResolutionPolicy::Lattice(LatticeOp::SumInt));
        eng.set_kind_policy(p_hyb, k_lww, ResolutionPolicy::LastWriteWins);
        eng.set_frame_policy(main, p_hyb).unwrap();
    });

    // 1. Strict conflict: first tx succeeds, concurrent second tx aborts cleanly.
    let mut tx1 = db.begin_tx(main, id("a1")).unwrap();
    let mut tx2 = db.begin_tx(main, id("a2")).unwrap();
    let ts1 = tx1.next_timestamp(10);
    let ts2 = tx2.next_timestamp(11);
    tx1.stage(
        Assertion::builder(aid("s1"), k_strict, AssertionOp::Assert, ts1, id("a1"))
            .bind(r_sub, Atom::reference(e))
            .bind(r_val, Atom::utf8("one"))
            .build()
            .unwrap(),
    )
    .unwrap();
    tx2.stage(
        Assertion::builder(aid("s2"), k_strict, AssertionOp::Assert, ts2, id("a2"))
            .bind(r_sub, Atom::reference(e))
            .bind(r_val, Atom::utf8("two"))
            .build()
            .unwrap(),
    )
    .unwrap();
    assert!(tx1.commit().is_ok());
    assert!(matches!(
        tx2.commit(),
        Err(EngineError::Core(AxiomError::StrictSlotConflict { .. }))
    ));

    // 2. Lattice(SumInt): both concurrent txs commit and sum deterministically (10 + 25 = 35).
    let mut l1 = db.begin_tx(main, id("a1")).unwrap();
    let mut l2 = db.begin_tx(main, id("a2")).unwrap();
    let lt1 = l1.next_timestamp(20);
    let lt2 = l2.next_timestamp(21);
    l1.stage(
        Assertion::builder(aid("sum1"), k_sum, AssertionOp::Assert, lt1, id("a1"))
            .bind(r_sub, Atom::reference(e))
            .bind(r_val, Atom::int64(10))
            .build()
            .unwrap(),
    )
    .unwrap();
    l2.stage(
        Assertion::builder(aid("sum2"), k_sum, AssertionOp::Assert, lt2, id("a2"))
            .bind(r_sub, Atom::reference(e))
            .bind(r_val, Atom::int64(25))
            .build()
            .unwrap(),
    )
    .unwrap();
    assert!(l1.commit().is_ok());
    let r2 = l2.commit().unwrap();
    assert_eq!(r2.resolution_assertions.len(), 1);

    // 3. LastWriteWins: both concurrent txs commit, higher timestamp wins.
    let mut w1 = db.begin_tx(main, id("a1")).unwrap();
    let mut w2 = db.begin_tx(main, id("a2")).unwrap();
    let wt1 = w1.next_timestamp(30);
    let wt2 = w2.next_timestamp(40);
    w1.stage(
        Assertion::builder(aid("w1"), k_lww, AssertionOp::Assert, wt1, id("a1"))
            .bind(r_sub, Atom::reference(e))
            .bind(r_val, Atom::utf8("older"))
            .build()
            .unwrap(),
    )
    .unwrap();
    w2.stage(
        Assertion::builder(aid("w2"), k_lww, AssertionOp::Assert, wt2, id("a2"))
            .bind(r_sub, Atom::reference(e))
            .bind(r_val, Atom::utf8("newer"))
            .build()
            .unwrap(),
    )
    .unwrap();
    assert!(w1.commit().is_ok());
    assert!(w2.commit().is_ok());

    let doc = db.read(|eng| eng.project_document(main, e)).unwrap();
    assert_eq!(
        doc.fields.get(&(k_strict, r_val)).unwrap(),
        &vec![Atom::utf8("one")]
    );
    assert_eq!(
        doc.fields.get(&(k_sum, r_val)).unwrap(),
        &vec![Atom::int64(35)]
    );
    assert_eq!(
        doc.fields.get(&(k_lww, r_val)).unwrap(),
        &vec![Atom::utf8("newer")]
    );
    assert!(db.read(|eng| eng.verify_all_axioms()).is_ok());
}

#[test]
fn multithreaded_group_commit_and_concurrent_readers_stress() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(id("db:m34-mt"));
    let db = ConcurrentAxiom::open(vfs.clone(), cfg.clone()).unwrap();
    let main = db.main_frame();
    let p_mt = PolicyId::from_label("policy:mt");
    let k_counter = kind("mt:counter");
    let k_item = kind("mt:item");
    let r_sub = role("subject");
    let r_val = role("value");

    db.write(|eng| {
        eng.persist_policy(p_mt, ResolutionPolicy::Strict).unwrap();
        eng.persist_kind_policy(
            p_mt,
            k_counter,
            ResolutionPolicy::Lattice(LatticeOp::SumInt),
        )
        .unwrap();
        eng.persist_frame_policy(main, p_mt).unwrap();
    });

    let writers = 8usize;
    let txs_per_writer = 25usize;
    let readers = 4usize;
    let stop_readers = Arc::new(AtomicUsize::new(0));
    let start_barrier = Arc::new(Barrier::new(writers));

    let mut handles = Vec::new();
    for r in 0..readers {
        let db_r = db.clone();
        let stop = Arc::clone(&stop_readers);
        handles.push(thread::spawn(move || {
            let mut reads = 0usize;
            while stop.load(Ordering::Relaxed) == 0 {
                let _ = db_r.read(|eng| {
                    let _ = eng.project_document(main, id("Counter#global"));
                    eng.project_hypergraph(main, r_sub, &Atom::reference(id("Counter#global")))
                        .map(|v| v.len())
                });
                reads += 1;
                if reads > 5_000 {
                    break;
                }
            }
            let _ = (r, reads);
        }));
    }

    let mut writer_handles = Vec::new();
    for w in 0..writers {
        let db_w = db.clone();
        let barrier = Arc::clone(&start_barrier);
        writer_handles.push(thread::spawn(move || {
            let actor = Identity::from_label(&format!("writer:{w}"));
            barrier.wait();
            for step in 0..txs_per_writer {
                let mut tx = db_w.begin_tx(main, actor).unwrap();
                let ts = tx.next_timestamp(1_000 + (w as u64) * 100 + step as u64);
                let item_id = AssertionId::from_u128(10_000 + (w * 1_000 + step) as u128);
                let item_entity = Identity::from_u128(50_000 + (w * 1_000 + step) as u128);
                tx.stage(
                    Assertion::builder(item_id, k_item, AssertionOp::Assert, ts, actor)
                        .bind(r_sub, Atom::reference(item_entity))
                        .bind(r_val, Atom::int64((w + step) as i64))
                        .build()
                        .unwrap(),
                )
                .unwrap();
                let ctr_id = AssertionId::from_u128(90_000 + (w * 1_000 + step) as u128);
                let ts2 = tx.next_timestamp(1_000 + (w as u64) * 100 + step as u64 + 1);
                tx.stage(
                    Assertion::builder(ctr_id, k_counter, AssertionOp::Assert, ts2, actor)
                        .bind(r_sub, Atom::reference(id("Counter#global")))
                        .bind(r_val, Atom::int64(1))
                        .build()
                        .unwrap(),
                )
                .unwrap();
                tx.commit().unwrap();
            }
        }));
    }

    for h in writer_handles {
        h.join().unwrap();
    }
    stop_readers.store(1, Ordering::Relaxed);
    for h in handles {
        h.join().unwrap();
    }

    let stats = db.group_commit_stats();
    assert_eq!(stats.total_committed_txs, (writers * txs_per_writer) as u64);
    assert_eq!(stats.total_aborted_txs, 0);
    assert!(stats.total_fsyncs <= stats.total_committed_txs);
    assert!(db.read(|eng| eng.verify_all_axioms()).is_ok());
    let ctr_doc = db
        .read(|eng| eng.project_document(main, id("Counter#global")))
        .unwrap();
    assert_eq!(
        ctr_doc.fields.get(&(k_counter, r_val)).unwrap(),
        &vec![Atom::int64((writers * txs_per_writer) as i64)]
    );

    // Reopen strictly from disk (zero manual schema/policy re-registration!).
    drop(db);
    let reopened = AxiomEngine::open(vfs, cfg).unwrap();
    assert!(reopened.verify_all_axioms().is_ok());
    let reopened_ctr = reopened
        .project_document(main, id("Counter#global"))
        .unwrap();
    assert_eq!(
        reopened_ctr.fields.get(&(k_counter, r_val)).unwrap(),
        &vec![Atom::int64((writers * txs_per_writer) as i64)]
    );
}
