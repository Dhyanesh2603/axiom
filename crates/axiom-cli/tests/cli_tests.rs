use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, RoleId};
use axiom_engine::{AxiomEngine, EngineConfig};

const AXIOM_BIN: &str = env!("CARGO_BIN_EXE_axiom");

#[test]
fn cli_bench_mem_succeeds() {
    let out = Command::new(AXIOM_BIN)
        .args(["bench", "--count", "200", "--mode", "mem"])
        .output()
        .expect("run axiom bench");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Axiom v5 Benchmarks (MemVfs, count=200)"));
    assert!(stdout.contains("seal_segment"));
}

#[test]
fn cli_sim_succeeds() {
    let out = Command::new(AXIOM_BIN)
        .args(["sim", "--seeds", "5", "--steps", "25"])
        .output()
        .expect("run axiom sim");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("SIMULATION PASSED: 5 seeds x 25 steps"));
}

#[test]
fn cli_inspect_and_verify_real_store() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("axiom-cli-test-{nonce}"));

    {
        let mut engine =
            AxiomEngine::open_path(&dir, EngineConfig::new(Identity::from_label("db:cli-test")))
                .unwrap();
        let main = engine.main_frame();
        for i in 0..5u128 {
            let ts = engine.clock().tick(10 + i as u64);
            let a = Assertion::builder(
                AssertionId::from_u128(i + 1),
                KindId::from_label("attr:title"),
                AssertionOp::Assert,
                ts,
                Identity::from_label("actor:cli"),
            )
            .bind(
                RoleId::from_label("subject"),
                Atom::reference(Identity::from_u128(i + 100)),
            )
            .bind(RoleId::from_label("value"), Atom::utf8(format!("t-{i}")))
            .build()
            .unwrap();
            engine.append(main, a).unwrap();
        }
        engine.seal_segment().unwrap();
    }

    let dir_str = dir.to_str().unwrap();
    let inspect_out = Command::new(AXIOM_BIN)
        .args(["inspect", dir_str])
        .output()
        .expect("run axiom inspect");
    assert!(
        inspect_out.status.success(),
        "inspect stderr: {}",
        String::from_utf8_lossy(&inspect_out.stderr)
    );
    assert!(String::from_utf8_lossy(&inspect_out.stdout).contains("segments        : 1"));

    let verify_out = Command::new(AXIOM_BIN)
        .args(["verify", dir_str])
        .output()
        .expect("run axiom verify");
    assert!(
        verify_out.status.success(),
        "verify stderr: {}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
    assert!(String::from_utf8_lossy(&verify_out.stdout).contains("VERIFICATION PASSED"));

    let query_out = Command::new(AXIOM_BIN)
        .args([
            "query",
            dir_str,
            r#"FIND COUNT(?s) IN "main" WHERE (kind: "attr:title", subject: ?s, value: ?v)"#,
        ])
        .output()
        .expect("run axiom query");
    assert!(
        query_out.status.success(),
        "query stderr: {}",
        String::from_utf8_lossy(&query_out.stderr)
    );
    let q_stdout = String::from_utf8_lossy(&query_out.stdout);
    assert!(q_stdout.contains("UInt64(5)"), "stdout: {q_stdout}");

    let profile_out = Command::new(AXIOM_BIN)
        .args(["profile", dir_str])
        .output()
        .expect("run axiom profile");
    assert!(
        profile_out.status.success(),
        "profile stderr: {}",
        String::from_utf8_lossy(&profile_out.stderr)
    );
    let p_stdout = String::from_utf8_lossy(&profile_out.stdout);
    assert!(
        p_stdout.contains("Axiom Store Profile"),
        "stdout: {p_stdout}"
    );
    assert!(p_stdout.contains("vectors_indexed"), "stdout: {p_stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}
