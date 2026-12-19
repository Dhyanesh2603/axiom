use axiom_sim::{SimConfig, run_simulation};

#[test]
fn deterministic_1000_seed_crash_and_axiom_fuzz() {
    let mut total_ops = 0usize;
    let mut total_faults = 0usize;
    let mut total_torn = 0usize;
    let mut total_merges_ok = 0usize;
    let mut total_merges_rejected = 0usize;

    for seed in 0..1_000u64 {
        let stats = run_simulation(SimConfig::for_seed(seed, 40))
            .unwrap_or_else(|err| panic!("simulation failed: {err}"));
        total_ops += stats.steps_executed;
        total_faults += stats.injected_sync_faults;
        total_torn += stats.torn_tails_recovered;
        total_merges_ok += stats.merges_ok;
        total_merges_rejected += stats.merges_strict_rejected;
    }

    assert_eq!(total_ops, 40_000);
    assert!(total_faults > 0, "expected injected sync faults");
    assert!(total_torn > 0, "expected torn WAL tail recoveries");
    assert!(
        total_merges_ok + total_merges_rejected > 0,
        "expected merges"
    );
}

#[test]
fn deep_multi_segment_branch_stress() {
    for seed in 10_000..10_010u64 {
        let mut cfg = SimConfig::for_seed(seed, 250);
        cfg.entity_count = 10;
        cfg.max_frames = 7;
        cfg.auto_seal_threshold = Some(10);
        let stats = run_simulation(cfg).unwrap_or_else(|err| panic!("deep sim failed: {err}"));
        assert_eq!(stats.steps_executed, 250);
        assert!(stats.oracle_checks >= 16);
    }
}

#[test]
fn same_seed_is_bit_for_bit_reproducible() {
    let a = run_simulation(SimConfig::for_seed(42, 120)).unwrap();
    let b = run_simulation(SimConfig::for_seed(42, 120)).unwrap();
    assert_eq!(a, b);
}

#[test]
fn deterministic_rga_and_blob_crash_recovery_stress() {
    use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, RoleId};
    use axiom_engine::{AxiomEngine, EngineConfig};
    use axiom_storage::MemVfs;

    for seed in 0..50u64 {
        let vfs = MemVfs::new();
        let cfg = EngineConfig::new(Identity::from_label(&format!("db:rga-blob-{seed}")));
        let seq_id = Identity::from_label("seq:stress");
        let actor = Identity::from_label("actor:sim");
        let k_blob = KindId::from_label("asset:blob");
        let r_subj = RoleId::from_label("subject");
        let r_data = RoleId::from_label("data");

        let (expected_seq, expected_blob_atom, expected_blob_bytes, main) = {
            let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
            let main = engine.main_frame();
            let mut last = None;
            let mut live_vals = Vec::new();
            for step in 0..16u64 {
                let val = Atom::int64((seed * 100 + step) as i64);
                let eid = engine
                    .seq_insert_after(main, seq_id, last, val.clone(), actor)
                    .unwrap();
                if step % 4 == 2 {
                    engine.seq_delete(main, eid, actor).unwrap();
                } else {
                    live_vals.push(val);
                    last = Some(eid);
                }
                if step == 7 {
                    engine.seal_segment().unwrap();
                }
            }

            let blob_bytes: Vec<u8> = (0..(6 * 1024))
                .map(|i| ((i as u64 + seed * 17) & 0xff) as u8)
                .collect();
            let blob_atom = engine.put_blob(&blob_bytes).unwrap();
            let ts = engine.clock().tick(500 + seed);
            let a = Assertion::builder(
                AssertionId::from_label(&format!("blob-a:{seed}")),
                k_blob,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(r_subj, Atom::reference(Identity::from_label("asset:1")))
            .bind(r_data, blob_atom.clone())
            .build()
            .unwrap();
            engine.append(main, a).unwrap();
            engine.seal_segment().unwrap();

            // Inject sync fault during compaction, then simulate power loss.
            vfs.fail_next_sync();
            let _ = engine.compact_segments();
            vfs.simulate_crash();
            (live_vals, blob_atom, blob_bytes, main)
        };

        let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
        let recovered_seq: Vec<Atom> = engine
            .project_sequence(main, seq_id)
            .unwrap()
            .into_iter()
            .map(|e| e.value)
            .collect();
        assert_eq!(recovered_seq, expected_seq);
        assert_eq!(
            engine.get_blob(&expected_blob_atom).unwrap(),
            expected_blob_bytes
        );

        let report = engine.compact_segments().unwrap();
        assert!(report.segments_after <= 1);
        assert_eq!(
            engine.get_blob(&expected_blob_atom).unwrap(),
            expected_blob_bytes
        );
    }
}
