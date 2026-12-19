//! `axiom sim [--seeds <n>] [--steps <n>]` — deterministic fault-injection simulation runner.

use std::time::Instant;

use axiom_sim::{SimConfig, SimStats, run_simulation};

pub fn run_sim_cli(seeds: u64, steps: usize) -> Result<(), String> {
    let start = Instant::now();
    let mut agg = SimStats::default();

    for seed in 0..seeds {
        let stats = run_simulation(SimConfig::for_seed(seed, steps))?;
        agg.steps_executed += stats.steps_executed;
        agg.appends += stats.appends;
        agg.updates += stats.updates;
        agg.retracts += stats.retracts;
        agg.hierarchy_edges += stats.hierarchy_edges;
        agg.events += stats.events;
        agg.forks += stats.forks;
        agg.pins += stats.pins;
        agg.merges_ok += stats.merges_ok;
        agg.merges_strict_rejected += stats.merges_strict_rejected;
        agg.seals += stats.seals;
        agg.injected_sync_faults += stats.injected_sync_faults;
        agg.crashes_recovered += stats.crashes_recovered;
        agg.torn_tails_recovered += stats.torn_tails_recovered;
        agg.oracle_checks += stats.oracle_checks;
    }

    let elapsed = start.elapsed();
    println!(
        "SIMULATION PASSED: {seeds} seeds x {steps} steps ({} ops) in {:.2}s",
        agg.steps_executed,
        elapsed.as_secs_f64()
    );
    println!(
        "  appends={} updates={} retracts={} edges={} events={}",
        agg.appends, agg.updates, agg.retracts, agg.hierarchy_edges, agg.events
    );
    println!(
        "  forks={} pins={} merges_ok={} merges_rejected={} seals={}",
        agg.forks, agg.pins, agg.merges_ok, agg.merges_strict_rejected, agg.seals
    );
    println!(
        "  sync_faults={} crashes_recovered={} torn_tails_recovered={} oracle_checks={}",
        agg.injected_sync_faults,
        agg.crashes_recovered,
        agg.torn_tails_recovered,
        agg.oracle_checks
    );
    Ok(())
}
