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
