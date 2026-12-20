//! `axiom sync <dir> <remote_addr> <frame> [--db-id <label>]` — live TCP Merkle-DAG sync.

use std::net::SocketAddr;
use std::path::Path;

use axiom_cluster::sync_frame_over_tcp;
use axiom_core::Identity;
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_query::resolve_frame_id;
use axiom_storage::{OsVfs, load_latest_manifest};

pub fn run_sync(
    dir: &str,
    remote_addr: &str,
    frame_label: &str,
    db_id_label: Option<&str>,
) -> Result<(), String> {
    let addr: SocketAddr = remote_addr
        .parse()
        .map_err(|e| format!("invalid remote address '{remote_addr}': {e}"))?;
    if !Path::new(dir).is_dir() {
        return Err(format!("directory not found: '{dir}'"));
    }
    let vfs = OsVfs::open(dir).map_err(|e| format!("open dir '{dir}': {e}"))?;
    let manifest = load_latest_manifest(&vfs)
        .map_err(|e| format!("read manifest: {e}"))?
        .ok_or_else(|| format!("no valid manifest found in '{dir}'"))?;
    let db_id = match db_id_label {
        Some(label) => {
            let expected = Identity::from_label(label);
            if manifest.db_id != expected {
                return Err(format!(
                    "db_id mismatch: expected {expected}, found {}",
                    manifest.db_id
                ));
            }
            expected
        }
        None => manifest.db_id,
    };

    let mut engine = AxiomEngine::open(vfs, EngineConfig::new(db_id))
        .map_err(|e| format!("open engine: {e}"))?;
    let frame_id = resolve_frame_id(frame_label);
    let report = sync_frame_over_tcp(&mut engine, addr, frame_id)?;
    println!("=== Axiom Sync Complete ({remote_addr}, frame={frame_label}) ===");
    println!("  differing_buckets      : {}", report.differing_buckets);
    println!(
        "  transferred_assertions : {}",
        report.transferred_assertions
    );
    println!("  resolutions_created    : {}", report.resolutions_created);
    Ok(())
}
