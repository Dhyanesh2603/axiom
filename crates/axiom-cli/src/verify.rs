//! `axiom verify <dir> [--db-id <label>]` — checksum & Axiom 1–10 audit.

use axiom_core::Identity;
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::{OsVfs, load_latest_manifest};

pub fn run_verify(dir: &str, db_id_label: Option<&str>) -> Result<(), String> {
    let vfs = OsVfs::open(dir).map_err(|e| format!("failed to open '{dir}': {e}"))?;
    let db_id = match db_id_label {
        Some(label) => Identity::from_label(label),
        None => {
            let manifest = load_latest_manifest(&vfs)
                .map_err(|e| format!("manifest load failed: {e}"))?
                .ok_or_else(|| format!("no valid .axman manifest found in '{dir}'"))?;
            manifest.db_id
        }
    };

    let engine = AxiomEngine::open(vfs, EngineConfig::new(db_id))
        .map_err(|e| format!("engine recovery failed: {e}"))?;

    match engine.verify_all_axioms() {
        Ok(()) => {
            println!("VERIFICATION PASSED: {dir}");
            println!("  db_id              : {db_id}");
            println!("  segments_verified  : {}", engine.segment_count());
            println!("  unsealed_in_wal    : {}", engine.unsealed_count());
            println!("  indexed_assertions : {}", engine.index().len());
            println!("  axioms_checked     : 1, 2, 3, 6, 7, 8, 9 (CRC32C + recovery)");
            Ok(())
        }
        Err(errs) => {
            for err in &errs {
                eprintln!("  VIOLATION: {err}");
            }
            Err(format!(
                "VERIFICATION FAILED with {} axiom violation(s)",
                errs.len()
            ))
        }
    }
}
