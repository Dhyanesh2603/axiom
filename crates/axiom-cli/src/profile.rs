//! `axiom profile <dir> [--db-id <label>]` — engine, strata, cache, segment, and vector profiler.

use std::path::Path;

use axiom_core::Identity;
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::{OsVfs, Vfs, load_latest_manifest, read_segment, segment_filename};

pub fn run_profile(dir: &str, db_id_label: Option<&str>) -> Result<(), String> {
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

    let engine = AxiomEngine::open_readonly(vfs.clone(), EngineConfig::new(db_id))
        .map_err(|e| format!("open engine: {e}"))?;
    let ds = engine.dual_strata_stats();
    let cs = engine.cache_stats();

    let mut total_seg_bytes = 0usize;
    let mut archetype_blocks = 0usize;
    for &seg_id in &manifest.segments {
        if let Ok(bytes) = vfs.read_all(&segment_filename(seg_id)) {
            total_seg_bytes += bytes.len();
        }
        if let Ok(seg) = read_segment(&vfs, seg_id) {
            archetype_blocks += seg.archetype_block_count();
        }
    }

    println!("=== Axiom Store Profile: {dir} ===");
    println!("  db_id               : {db_id}");
    println!("  manifest_generation : {}", manifest.generation);
    println!(
        "  segments            : {} ({total_seg_bytes} bytes, {archetype_blocks} archetype blocks)",
        manifest.segments.len()
    );
    println!(
        "  assertions          : {} total (hot={}, cold={})",
        ds.total_assertions, ds.hot_active_assertions, ds.cold_historical_assertions
    );
    println!(
        "  frames              : {} live ({} pinned)",
        ds.live_frames, ds.pinned_frames
    );
    println!("  vectors_indexed     : {}", engine.index().vector.len());
    println!(
        "  buffer_pool_budget  : {} bytes (hits={}, misses={}, evictions={})",
        cs.budget_bytes, cs.hits, cs.misses, cs.evictions
    );
    Ok(())
}
