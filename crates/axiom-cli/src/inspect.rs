//! `axiom inspect <dir>` — dumps manifest, segments, and WAL metadata.

use axiom_storage::{OsVfs, WAL_FILENAME, Wal, load_latest_manifest, read_segment};

pub fn run_inspect(dir: &str) -> Result<(), String> {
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
        println!(
            "  [seg {:016}] assertions={} blocks={} symbols={} hlc={}..{}",
            seg.header.segment_id,
            seg.footer.assertion_count,
            seg.footer.block_count,
            seg.symbols.len(),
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

    let (_, wal_rec) = Wal::open_or_create(vfs, manifest.db_id, manifest.wal_epoch, 1)
        .map_err(|e| format!("WAL inspect failed ({WAL_FILENAME}): {e}"))?;
    println!(
        "wal             : epoch={} records={} last_lsn={} truncated_bytes={}",
        wal_rec.header.wal_epoch,
        wal_rec.records.len(),
        wal_rec.last_lsn,
        wal_rec.truncated_bytes
    );

    Ok(())
}
