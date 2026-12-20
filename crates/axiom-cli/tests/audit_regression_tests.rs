use std::fs::{self, OpenOptions};
use std::io::Write;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, RoleId};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::WAL_FILENAME;

const AXIOM_BIN: &str = env!("CARGO_BIN_EXE_axiom");

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("axiom-audit-cli-{tag}-{nonce}"))
}

#[test]
fn verify_and_inspect_are_readonly_and_fail_on_wal_or_blob_corruption() {
    // Nonexistent directory must fail (and NOT create a new DB).
    let missing = temp_dir("missing");
    let out = Command::new(AXIOM_BIN)
        .args(["verify", missing.to_str().unwrap(), "--db-id", "db:ghost"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!missing.exists());

    // Build store with a blob ref, verify it passes, then corrupt blob & WAL tail.
    let dir = temp_dir("corrupt");
    let blob_hash;
    {
        let mut engine = AxiomEngine::open_path(
            &dir,
            EngineConfig::new(Identity::from_label("db:cli-audit")),
        )
        .unwrap();
        let main = engine.main_frame();
        let blob_atom = engine
            .put_blob_forced(b"axiom-immutable-payload", 64)
            .unwrap();
        blob_hash = match &blob_atom {
            Atom::Lit(axiom_core::Literal::BlobRef { sha256, .. }) => *sha256,
            _ => panic!("expected BlobRef"),
        };
        let ts = engine.clock().tick(1);
        let a = Assertion::builder(
            AssertionId::from_label("b1"),
            KindId::from_label("doc:blob"),
            AssertionOp::Assert,
            ts,
            Identity::from_label("actor:cli"),
        )
        .bind(RoleId::from_label("subject"), Atom::utf8("d1"))
        .bind(RoleId::from_label("data"), blob_atom)
        .build()
        .unwrap();
        engine.append(main, a).unwrap();
    }

    let ok_out = Command::new(AXIOM_BIN)
        .args(["verify", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        ok_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );

    // Append trailing garbage to WAL; verify must FAIL without truncating it!
    let wal_path = dir.join(WAL_FILENAME);
    let len_before = fs::metadata(&wal_path).unwrap().len();
    {
        let mut f = OpenOptions::new().append(true).open(&wal_path).unwrap();
        f.write_all(b"GARBAGE-TAIL").unwrap();
    }
    let len_corrupt = fs::metadata(&wal_path).unwrap().len();
    assert_eq!(len_corrupt, len_before + 12);

    let inspect_out = Command::new(AXIOM_BIN)
        .args(["inspect", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(inspect_out.status.success());
    assert_eq!(
        fs::metadata(&wal_path).unwrap().len(),
        len_corrupt,
        "inspect must NOT truncate WAL"
    );

    let verify_wal_err = Command::new(AXIOM_BIN)
        .args(["verify", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        !verify_wal_err.status.success(),
        "verify must fail on corrupt WAL tail"
    );
    assert_eq!(
        fs::metadata(&wal_path).unwrap().len(),
        len_corrupt,
        "verify must NOT truncate WAL"
    );

    // Repair WAL by removing our garbage tail, then delete the `.axblob` file -> verify must FAIL.
    let mut wal_bytes = fs::read(&wal_path).unwrap();
    wal_bytes.truncate(len_before as usize);
    fs::write(&wal_path, wal_bytes).unwrap();

    let blob_file = dir.join(axiom_storage::blob_filename(&blob_hash));
    assert!(blob_file.exists(), "expected blob file {blob_file:?}");
    fs::remove_file(&blob_file).unwrap();
    let verify_blob_err = Command::new(AXIOM_BIN)
        .args(["verify", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        !verify_blob_err.status.success(),
        "verify must fail on missing/corrupt blob"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn verify_is_strictly_readonly_query_rejects_missing_dir_and_unknown_flags_fail() {
    let dir = temp_dir("verify-ro");
    {
        let _engine =
            AxiomEngine::open_path(&dir, EngineConfig::new(Identity::from_label("db:vro")))
                .unwrap();
    }
    let wal_path = dir.join(WAL_FILENAME);
    let tmp_path = dir.join("leftover.tmp");
    let _ = fs::remove_file(&wal_path);
    fs::write(&tmp_path, b"keep-me").unwrap();

    let out = Command::new(AXIOM_BIN)
        .args(["verify", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!wal_path.exists(), "verify must NOT create missing WAL");
    assert!(tmp_path.exists(), "verify must NOT delete .tmp files");

    let ghost = temp_dir("query-ghost");
    let q_out = Command::new(AXIOM_BIN)
        .args([
            "query",
            ghost.to_str().unwrap(),
            r#"FIND ?x WHERE (kind: "k", subject: ?x)"#,
            "--db-id",
            "db:nope",
        ])
        .output()
        .unwrap();
    assert!(!q_out.status.success());
    assert!(!ghost.exists(), "query --db-id must NOT create missing dir");

    let flag_out = Command::new(AXIOM_BIN)
        .args(["studio", dir.to_str().unwrap(), "--demp"])
        .output()
        .unwrap();
    assert!(!flag_out.status.success(), "unknown flag --demp must fail");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inspect_does_not_create_missing_wal_file() {
    let dir = temp_dir("inspect-nowal");
    {
        let _engine =
            AxiomEngine::open_path(&dir, EngineConfig::new(Identity::from_label("db:nowal")))
                .unwrap();
    }
    let wal_path = dir.join(WAL_FILENAME);
    let _ = fs::remove_file(&wal_path);
    assert!(!wal_path.exists());

    let out = Command::new(AXIOM_BIN)
        .args(["inspect", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!wal_path.exists(), "inspect must NOT create missing WAL");

    let _ = fs::remove_dir_all(&dir);
}
