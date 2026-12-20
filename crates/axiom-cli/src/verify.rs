//! `axiom verify <dir> [--db-id <label>]` — strictly read-only checksum & Axiom 1–10 audit.

use std::collections::BTreeSet;
use std::path::Path;

use axiom_core::{Atom, Identity, Literal};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::{OsVfs, WAL_FILENAME, Wal, load_latest_manifest, read_segment};

pub fn run_verify(dir: &str, db_id_label: Option<&str>) -> Result<(), String> {
    if !Path::new(dir).is_dir() {
        return Err(format!("VERIFICATION FAILED: directory not found: '{dir}'"));
    }
    let vfs = OsVfs::open(dir).map_err(|e| format!("failed to open '{dir}': {e}"))?;
    let manifest = load_latest_manifest(&vfs)
        .map_err(|e| format!("manifest load failed: {e}"))?
        .ok_or_else(|| format!("no valid .axman manifest found in '{dir}'"))?;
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

    // Read-only segment & WAL integrity checks BEFORE opening AxiomEngine (no mutation/truncation).
    for &seg_id in &manifest.segments {
        read_segment(&vfs, seg_id).map_err(|e| format!("segment {seg_id} invalid: {e}"))?;
    }
    if let Some(wal_rec) = Wal::inspect_readonly(&vfs, db_id)
        .map_err(|e| format!("WAL inspect failed ({WAL_FILENAME}): {e}"))?
        && wal_rec.truncated_bytes > 0
    {
        return Err(format!(
            "VERIFICATION FAILED: corrupt/torn WAL tail ({} byte(s) in {WAL_FILENAME})",
            wal_rec.truncated_bytes
        ));
    }

    let engine = AxiomEngine::open_readonly(vfs.clone(), EngineConfig::new(db_id))
        .map_err(|e| format!("engine recovery failed: {e}"))?;

    // Verify all external `.axblob` files referenced by live BlobRef assertions.
    let mut blobs_checked = BTreeSet::new();
    for a in engine.assertions_iter() {
        for atom in a.bindings.values() {
            if let Atom::Lit(Literal::BlobRef {
                sha256, byte_len, ..
            }) = atom
                && blobs_checked.insert(*sha256)
            {
                let data = engine
                    .storage()
                    .blob_store()
                    .get(sha256)
                    .map_err(|e| format!("VERIFICATION FAILED: blob corrupted: {e}"))?;
                if data.len() as u64 != *byte_len {
                    return Err(format!(
                        "VERIFICATION FAILED: blob length mismatch (expected {byte_len}, got {})",
                        data.len()
                    ));
                }
            }
        }
    }

    match engine.verify_all_axioms() {
        Ok(()) => {
            println!("VERIFICATION PASSED: {dir}");
            println!("  db_id              : {db_id}");
            println!("  segments_verified  : {}", engine.segment_count());
            println!("  unsealed_in_wal    : {}", engine.unsealed_count());
            println!("  blobs_verified     : {}", blobs_checked.len());
            println!("  indexed_assertions : {}", engine.index().len());
            println!("  axioms_checked     : 1, 2, 3, 6, 7, 8, 9 (CRC32C + SHA-256 + recovery)");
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
