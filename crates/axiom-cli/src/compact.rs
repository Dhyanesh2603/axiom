//! `axiom compact <dir> [--db-id <label>]` — multi-segment `.axseg` v2 merge compaction.

use std::path::Path;

use axiom_core::Identity;
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::{OsVfs, load_latest_manifest};

pub fn run_compact(dir: &str, db_id_label: Option<&str>) -> Result<(), String> {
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
    let report = engine
        .compact_segments()
        .map_err(|e| format!("compact segments: {e}"))?;
    println!("=== Axiom Compaction Complete: {dir} ===");
    println!(
        "  segments            : {} -> {}",
        report.segments_before, report.segments_after
    );
    println!(
        "  bytes               : {} -> {}",
        report.bytes_before, report.bytes_after
    );
    println!("  assertions_retained : {}", report.assertions_retained);
    println!("  blobs_reclaimed     : {}", report.blobs_reclaimed);
    Ok(())
}
