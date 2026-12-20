use std::io::Write;
use std::process::{Command, Stdio};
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
    assert!(stdout.contains("Axiom v1.1.0 Benchmarks (MemVfs, count=200)"));
    assert!(stdout.contains("seal_segment"));
    assert!(stdout.contains("sequence_rga_edit"));
    assert!(stdout.contains("blob_cas_put_get"));
    assert!(stdout.contains("segment_compact"));
    assert!(stdout.contains("aql_group_by_avg"));
    assert!(stdout.contains("view_checkpoint_rt"));
    assert!(stdout.contains("tcp_merkle_sync"));
    assert!(stdout.contains("diff_agg_refresh"));
    assert!(stdout.contains("hnsw_vector_ann_10"));
    assert!(stdout.contains("aql_reach_bfs"));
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

        let ts2 = engine.clock().tick(100);
        let extra = Assertion::builder(
            AssertionId::from_u128(99),
            KindId::from_label("attr:title"),
            AssertionOp::Assert,
            ts2,
            Identity::from_label("actor:cli"),
        )
        .bind(
            RoleId::from_label("subject"),
            Atom::reference(Identity::from_u128(199)),
        )
        .bind(RoleId::from_label("value"), Atom::utf8("t-extra"))
        .build()
        .unwrap();
        engine.append(main, extra).unwrap();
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
    assert!(String::from_utf8_lossy(&inspect_out.stdout).contains("segments        : 2"));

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
    assert!(q_stdout.contains("UInt64(6)"), "stdout: {q_stdout}");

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

    let compact_out = Command::new(AXIOM_BIN)
        .args(["compact", dir_str])
        .output()
        .expect("run axiom compact");
    assert!(
        compact_out.status.success(),
        "compact stderr: {}",
        String::from_utf8_lossy(&compact_out.stderr)
    );
    let c_stdout = String::from_utf8_lossy(&compact_out.stdout);
    assert!(c_stdout.contains("2 -> 1"), "stdout: {c_stdout}");

    let blob_in = dir.join("sample.bin");
    let blob_out = dir.join("restored.bin");
    let payload = vec![0x3Cu8; 10 * 1024];
    std::fs::write(&blob_in, &payload).unwrap();
    let put_out = Command::new(AXIOM_BIN)
        .args(["blob", "put", dir_str, blob_in.to_str().unwrap()])
        .output()
        .expect("run axiom blob put");
    assert!(
        put_out.status.success(),
        "blob put stderr: {}",
        String::from_utf8_lossy(&put_out.stderr)
    );
    let put_stdout = String::from_utf8_lossy(&put_out.stdout);
    let hash = put_stdout
        .lines()
        .find_map(|line| line.strip_prefix("sha256       : "))
        .expect("sha256 line")
        .trim();
    let get_out = Command::new(AXIOM_BIN)
        .args(["blob", "get", dir_str, hash, blob_out.to_str().unwrap()])
        .output()
        .expect("run axiom blob get");
    assert!(
        get_out.status.success(),
        "blob get stderr: {}",
        String::from_utf8_lossy(&get_out.stderr)
    );
    assert_eq!(std::fs::read(&blob_out).unwrap(), payload);

    // Verify piped `axiom repl` handles .profile, AQL query, and .quit cleanly.
    let mut repl_child = Command::new(AXIOM_BIN)
        .args(["repl", dir_str])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn axiom repl");
    {
        let stdin = repl_child.stdin.as_mut().expect("repl stdin");
        stdin
            .write_all(
                b".profile\nFIND COUNT(?s) IN \"main\" WHERE (kind: \"attr:title\", subject: ?s, value: ?v)\n.quit\n",
            )
            .unwrap();
    }
    let repl_out = repl_child.wait_with_output().expect("wait axiom repl");
    assert!(
        repl_out.status.success(),
        "repl stderr: {}",
        String::from_utf8_lossy(&repl_out.stderr)
    );
    let r_stdout = String::from_utf8_lossy(&repl_out.stdout);
    assert!(r_stdout.contains("Axiom REPL v1.1.0"), "stdout: {r_stdout}");
    assert!(r_stdout.contains("assertions=6"), "stdout: {r_stdout}");
    assert!(r_stdout.contains("UInt64(6)"), "stdout: {r_stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}
