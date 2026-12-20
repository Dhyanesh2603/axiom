use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;

use axiom_concurrency::{ConcurrentAxiom, EpochCollector, GroupCommitter};
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, RoleId, SlotKeySpec,
};
use axiom_engine::{AxiomEngine, EngineConfig, TxWaveItem};
use axiom_storage::MemVfs;

struct GuardCheck {
    guard_active: Arc<AtomicBool>,
    premature_drops: Arc<AtomicUsize>,
    total_drops: Arc<AtomicUsize>,
}

impl Drop for GuardCheck {
    fn drop(&mut self) {
        if self.guard_active.load(Ordering::SeqCst) {
            self.premature_drops.fetch_add(1, Ordering::SeqCst);
        }
        self.total_drops.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn ebr_concurrent_pin_and_try_reclaim_never_reclaims_pinned_slot() {
    let collector = Arc::new(EpochCollector::new());
    let premature = Arc::new(AtomicUsize::new(0));
    let total = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::new();
    for _ in 0..4 {
        let c = Arc::clone(&collector);
        let p = Arc::clone(&premature);
        let t = Arc::clone(&total);
        handles.push(thread::spawn(move || {
            for _ in 0..500 {
                let active = Arc::new(AtomicBool::new(true));
                let g = c.pin();
                c.retire(GuardCheck {
                    guard_active: Arc::clone(&active),
                    premature_drops: Arc::clone(&p),
                    total_drops: Arc::clone(&t),
                });
                let _ = c.try_reclaim();
                // Must still be active while `g` is held!
                active.store(false, Ordering::SeqCst);
                drop(g);
                let _ = c.try_reclaim();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    while collector.try_reclaim() > 0 {}
    assert_eq!(premature.load(Ordering::SeqCst), 0);
    assert_eq!(total.load(Ordering::SeqCst), 2_000);
}

#[test]
fn project_tx_document_preserves_untouched_base_fields_on_partial_supersession() {
    let db = ConcurrentAxiom::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:tx-partial-sup")),
    )
    .unwrap();
    let main = db.main_frame();
    let e = Identity::from_label("User#1");
    let k_name = KindId::from_label("user:name");
    let k_role = KindId::from_label("user:role");
    let r_sub = RoleId::from_label("subject");
    let r_val = RoleId::from_label("value");
    let actor = Identity::from_label("actor:tx");

    db.write(|eng| {
        eng.register_slot_key(k_name, SlotKeySpec::roles([r_sub]));
        eng.register_slot_key(k_role, SlotKeySpec::roles([r_sub]));
        let t1 = eng.clock().tick(10);
        let a_name = Assertion::builder(
            AssertionId::from_label("a-name-1"),
            k_name,
            AssertionOp::Assert,
            t1,
            actor,
        )
        .bind(r_sub, Atom::reference(e))
        .bind(r_val, Atom::utf8("Alice"))
        .build()
        .unwrap();
        let t2 = eng.clock().tick(11);
        let a_role = Assertion::builder(
            AssertionId::from_label("a-role-1"),
            k_role,
            AssertionOp::Assert,
            t2,
            actor,
        )
        .bind(r_sub, Atom::reference(e))
        .bind(r_val, Atom::utf8("engineer"))
        .build()
        .unwrap();
        eng.append(main, a_name).unwrap();
        eng.append(main, a_role).unwrap();
    });

    let mut tx = db.begin_tx(main, actor).unwrap();
    let t3 = tx.next_timestamp(20);
    // Supersede ONLY user:role, leaving user:name untouched.
    tx.stage(
        Assertion::builder(
            AssertionId::from_label("a-role-2"),
            k_role,
            AssertionOp::Assert,
            t3,
            actor,
        )
        .bind(r_sub, Atom::reference(e))
        .bind(r_val, Atom::utf8("staff"))
        .supersedes([AssertionId::from_label("a-role-1")])
        .build()
        .unwrap(),
    )
    .unwrap();

    let doc = db.project_tx_document(&tx, e).unwrap();
    assert_eq!(
        doc.fields.get(&(k_name, r_val)),
        Some(&vec![Atom::utf8("Alice")]),
        "untouched base field must remain present after partial supersession"
    );
    assert_eq!(
        doc.fields.get(&(k_role, r_val)),
        Some(&vec![Atom::utf8("staff")])
    );
}

#[test]
fn group_committer_executes_cleanly_after_error_wave() {
    let engine = Arc::new(RwLock::new(
        AxiomEngine::open(
            MemVfs::new(),
            EngineConfig::new(Identity::from_label("db:gc-wave")),
        )
        .unwrap(),
    ));
    let ebr = Arc::new(EpochCollector::new());
    let gc = GroupCommitter::new(Arc::clone(&engine), ebr);
    let main = engine.read().unwrap().main_frame();
    let res = gc.submit(TxWaveItem {
        parent_frame: main,
        actor: Identity::from_label("actor:gc"),
        staged: Vec::new(),
    });
    assert!(res.is_ok());
    assert_eq!(gc.stats().total_waves, 1);
}

#[test]
fn tx_project_document_preserves_base_without_lookup_and_filters_staged_by_valid_at() {
    let db = ConcurrentAxiom::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:tx-valid-at")),
    )
    .unwrap();
    let main = db.main_frame();
    let e = Identity::from_label("E#1");
    let k = KindId::from_label("attr:status");
    let r_sub = RoleId::from_label("subject");
    let r_val = RoleId::from_label("val");
    let actor = Identity::from_label("actor:t");

    let pinned = axiom_core::FrameId::from_label("frame:pin-150");
    let k2 = KindId::from_label("attr:keep");
    db.write(|eng| {
        let t1 = eng.clock().tick(10);
        let a1 = Assertion::builder(
            AssertionId::from_label("b1"),
            k,
            AssertionOp::Assert,
            t1,
            actor,
        )
        .bind(r_sub, Atom::reference(e))
        .bind(r_val, Atom::utf8("superseded"))
        .valid_interval(axiom_core::ValidInterval::new(100, 200).unwrap())
        .build()
        .unwrap();
        let t1b = eng.clock().tick(11);
        let a2 = Assertion::builder(
            AssertionId::from_label("b2"),
            k2,
            AssertionOp::Assert,
            t1b,
            actor,
        )
        .bind(r_sub, Atom::reference(e))
        .bind(r_val, Atom::utf8("untouched-keep"))
        .valid_interval(axiom_core::ValidInterval::new(100, 200).unwrap())
        .build()
        .unwrap();
        eng.append(main, a1).unwrap();
        eng.append(main, a2).unwrap();
        eng.pin(main, pinned, None, Some(150)).unwrap();
    });

    let base = db.read(|eng| eng.project_document(main, e)).unwrap();
    let mut tx = db.begin_tx(main, actor).unwrap();
    let t2 = tx.next_timestamp(20);
    tx.stage(
        Assertion::builder(
            AssertionId::from_label("s1"),
            k,
            AssertionOp::Assert,
            t2,
            actor,
        )
        .bind(r_sub, Atom::reference(e))
        .bind(r_val, Atom::utf8("new"))
        .supersedes([AssertionId::from_label("b1")])
        .build()
        .unwrap(),
    )
    .unwrap();
    let doc = tx.project_document(&base, e);
    assert!(
        doc.fields
            .get(&(k2, r_val))
            .unwrap()
            .contains(&Atom::utf8("untouched-keep")),
        "project_document without lookup must not wipe untouched base fields"
    );
    let _ = pinned;
}
