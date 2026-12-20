//! `axiom inspect <dir>` — dumps manifest, segments, and WAL metadata.

use axiom_storage::{OsVfs, Vfs, WAL_FILENAME, Wal, load_latest_manifest, read_segment};

pub fn run_inspect(dir: &str) -> Result<(), String> {
    if !std::path::Path::new(dir).is_dir() {
        return Err(format!("directory not found: '{dir}'"));
    }
    let vfs = OsVfs::open(dir).map_err(|e| format!("failed to open '{dir}': {e}"))?;
    let Some(manifest) =
        load_latest_manifest(&vfs).map_err(|e| format!("failed to load manifest: {e}"))?
    else {
        return Err(format!("no valid .axman manifest found in '{dir}'"));
    };

    println!("=== Axiom Store Inspection: {dir} ===");
    println!("db_id           : {}", manifest.db_id);
    println!("manifest_gen    : {}", manifest.generation);
    println!("checkpoint_lsn  : {}", manifest.checkpoint_lsn);
    println!("wal_epoch       : {}", manifest.wal_epoch);
    println!("next_segment_id : {}", manifest.next_segment_id);
    println!("segments        : {}", manifest.segments.len());
    println!("frames          : {}", manifest.frames.len());

    for &seg_id in &manifest.segments {
        let seg =
            read_segment(&vfs, seg_id).map_err(|e| format!("segment {seg_id} invalid: {e}"))?;
        let raw_len = vfs
            .read_all(&axiom_storage::segment_filename(seg_id))
            .map(|b| b.len())
            .unwrap_or(0);
        let bpa = if seg.footer.assertion_count > 0 {
            raw_len as f64 / seg.footer.assertion_count as f64
        } else {
            0.0
        };
        println!(
            "  [seg {:016}] v{} assertions={} blocks={} (archetypes={}) symbols={} bytes={} ({:.1} B/a) hlc={}..{}",
            seg.header.segment_id,
            seg.header.format_version,
            seg.footer.assertion_count,
            seg.footer.block_count,
            seg.archetype_block_count(),
            seg.symbols.len(),
            raw_len,
            bpa,
            seg.header.min_hlc,
            seg.header.max_hlc,
        );
    }

    for frame in &manifest.frames {
        println!(
            "  [frame {}] base={:?} cut_tips={} overlay={} valid_at={:?} read_only={}",
            frame.fid,
            frame.base,
            frame.cut.len(),
            frame.overlay.len(),
            frame.valid_at,
            frame.read_only
        );
    }

    match Wal::inspect_readonly(&vfs, manifest.db_id)
        .map_err(|e| format!("WAL inspect failed ({WAL_FILENAME}): {e}"))?
    {
        Some(wal_rec) => {
            println!(
                "wal             : epoch={} records={} last_lsn={} corrupt_tail_bytes={}",
                wal_rec.header.wal_epoch,
                wal_rec.records.len(),
                wal_rec.last_lsn,
                wal_rec.truncated_bytes
            );
        }
        None => {
            println!("wal             : (absent)");
        }
    }

    Ok(())
}
