//! Unified `StorageManager` orchestrating `.axman`, `.axseg`, and `.axwal`.

use axiom_codec::{
    ByteReader, ByteWriter, CodecError, SymbolTable, WalRecordKind, decode_assertion_block,
    decode_symbol_table_block, encode_assertion_block, encode_symbol_table_block,
};
use axiom_core::{Assertion, AssertionId, FrameId, Identity};

use crate::error::StorageError;
use crate::manifest::{FrameDescriptor, Manifest, load_latest_manifest, write_manifest};
use crate::segment::{
    DEFAULT_BLOCK_TARGET_ENTRIES, LoadedSegment, read_segment, segment_filename, write_segment_v2,
};
use crate::vfs::Vfs;
use crate::wal::Wal;

/// Decoded batch recovered from a `WalRecordKind::BatchCommit` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredBatch {
    pub lsn: u64,
    pub frame_id: FrameId,
    pub assertions: Vec<Assertion>,
}

/// Decoded frame merge recovered from a `WalRecordKind::FrameMerge` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredMerge {
    pub lsn: u64,
    pub target_id: FrameId,
    pub imported_ids: Vec<AssertionId>,
    pub resolution_assertions: Vec<Assertion>,
}

/// Complete recovered state returned by [`StorageManager::open_or_create`].
#[derive(Debug, Clone)]
pub struct RecoveredStorage {
    pub manifest: Manifest,
    pub segments: Vec<LoadedSegment>,
    pub replayed_batches: Vec<RecoveredBatch>,
    pub replayed_frames: Vec<FrameDescriptor>,
    pub replayed_merges: Vec<RecoveredMerge>,
    pub replayed_drops: Vec<FrameId>,
    pub wal_truncated_bytes: usize,
}

/// Coordinates durable commits, immutable segment sealing, manifests, and crash recovery.
#[derive(Debug, Clone)]
pub struct StorageManager<V: Vfs> {
    vfs: V,
    manifest: Manifest,
    wal: Wal<V>,
}

impl<V: Vfs> StorageManager<V> {
    /// Opens an existing Axiom database or initializes a fresh one in `vfs`.
    ///
    /// Recovery steps (Axiom 9):
    /// 1. Clean orphaned `.tmp` files.
    /// 2. Load the highest CRC32C-valid `.axman` manifest generation.
    /// 3. Load and verify every referenced `.axseg` segment.
    /// 4. Open `.axwal`, truncate any torn/corrupt tail, and return records with `lsn > checkpoint_lsn`.
    pub fn open_or_create(
        vfs: V,
        db_id: Identity,
    ) -> Result<(Self, RecoveredStorage), StorageError> {
        cleanup_temp_files(&vfs)?;

        let manifest = match load_latest_manifest(&vfs)? {
            Some(m) => {
                if m.db_id != db_id {
                    return Err(StorageError::DbIdMismatch {
                        expected: db_id.to_string(),
                        found: m.db_id.to_string(),
                    });
                }
                m
            }
            None => {
                let m = Manifest::initial(db_id);
                write_manifest(&vfs, &m)?;
                m
            }
        };

        let mut segments = Vec::with_capacity(manifest.segments.len());
        for &seg_id in &manifest.segments {
            segments.push(read_segment(&vfs, seg_id)?);
        }

        let (wal, wal_recovery) = Wal::open_or_create(
            vfs.clone(),
            db_id,
            manifest.wal_epoch,
            manifest.checkpoint_lsn.saturating_add(1),
        )?;

        let mut replayed_batches = Vec::new();
        let mut replayed_frames = Vec::new();
        let mut replayed_merges = Vec::new();
        let mut replayed_drops = Vec::new();
        for rec in wal_recovery.records {
            if rec.lsn <= manifest.checkpoint_lsn {
                continue;
            }
            match rec.kind {
                WalRecordKind::BatchCommit => {
                    let (frame_id, assertions) = decode_batch_payload(&rec.payload)?;
                    replayed_batches.push(RecoveredBatch {
                        lsn: rec.lsn,
                        frame_id,
                        assertions,
                    });
                }
                WalRecordKind::FrameCreate => {
                    let mut reader = ByteReader::new(&rec.payload);
                    let desc = FrameDescriptor::decode_from(&mut reader)?;
                    reader.finish_exact()?;
                    replayed_frames.push(desc);
                }
                WalRecordKind::FrameMerge => {
                    let (target_id, imported_ids, resolution_assertions) =
                        decode_merge_payload(&rec.payload)?;
                    replayed_merges.push(RecoveredMerge {
                        lsn: rec.lsn,
                        target_id,
                        imported_ids,
                        resolution_assertions,
                    });
                }
                WalRecordKind::FrameDrop => {
                    let mut reader = ByteReader::new(&rec.payload);
                    let fid = FrameId::from_identity(reader.read_identity()?);
                    reader.finish_exact()?;
                    replayed_drops.push(fid);
                }
                WalRecordKind::CheckpointMarker => {
                    // Checkpoint marker record handled cleanly during replay.
                }
            }
        }

        let recovered = RecoveredStorage {
            manifest: manifest.clone(),
            segments,
            replayed_batches,
            replayed_frames,
            replayed_merges,
            replayed_drops,
            wal_truncated_bytes: wal_recovery.truncated_bytes,
        };
        Ok((Self { vfs, manifest, wal }, recovered))
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn vfs(&self) -> &V {
        &self.vfs
    }

    /// Durably appends a self-contained `BatchCommit` WAL record (`frame_id | SymbolTableBlock | AssertionBlock`).
    pub fn commit_assertions(
        &mut self,
        frame_id: FrameId,
        assertions: &[Assertion],
    ) -> Result<u64, StorageError> {
        let payload = encode_batch_payload(frame_id, assertions)?;
        self.wal.append_record(WalRecordKind::BatchCommit, payload)
    }

    /// Durably appends a `FrameCreate` record for `frame`.
    pub fn commit_frame_create(&mut self, frame: &FrameDescriptor) -> Result<u64, StorageError> {
        let mut writer = ByteWriter::new();
        frame.encode_into(&mut writer);
        self.wal
            .append_record(WalRecordKind::FrameCreate, writer.into_bytes())
    }

    /// Durably appends an atomic `FrameMerge` record capturing imported IDs and
    /// any synthesized resolution assertions (`target_id | imported_ids | SymbolTableBlock | AssertionBlock`).
    pub fn commit_frame_merge(
        &mut self,
        target_id: FrameId,
        imported_ids: &[AssertionId],
        resolution_assertions: &[Assertion],
    ) -> Result<u64, StorageError> {
        let payload = encode_merge_payload(target_id, imported_ids, resolution_assertions)?;
        self.wal.append_record(WalRecordKind::FrameMerge, payload)
    }

    /// Seals `assertions` into a new immutable `.axseg` **v2** Archetype segment, advances
    /// and persists `.axman` with the latest `frames` and checkpoint LSN, and rotates `.axwal`.
    pub fn seal_segment(
        &mut self,
        assertions: &[Assertion],
        frames: Vec<FrameDescriptor>,
    ) -> Result<u64, StorageError> {
        let seg_id = self.manifest.next_segment_id;
        write_segment_v2(&self.vfs, seg_id, assertions, DEFAULT_BLOCK_TARGET_ENTRIES)?;

        let checkpoint_lsn = self.wal.last_committed_lsn();
        let next_epoch = self.manifest.wal_epoch.checked_add(1).unwrap_or(1);
        let mut next_manifest = self.manifest.clone();
        next_manifest.generation = next_manifest.generation.checked_add(1).unwrap_or(1);
        next_manifest.checkpoint_lsn = checkpoint_lsn;
        next_manifest.wal_epoch = next_epoch;
        next_manifest.next_segment_id = seg_id.checked_add(1).unwrap_or(seg_id + 1);
        next_manifest.segments.push(seg_id);
        next_manifest.frames = frames;

        write_manifest(&self.vfs, &next_manifest)?;
        self.wal
            .reset_after_checkpoint(next_epoch, checkpoint_lsn)?;
        self.manifest = next_manifest;
        Ok(seg_id)
    }

    /// Durably appends a `WalRecordKind::FrameDrop` record for an ephemeral frame.
    pub fn commit_frame_drop(&mut self, fid: FrameId) -> Result<u64, StorageError> {
        self.wal
            .append_record(WalRecordKind::FrameDrop, fid.to_le_bytes().to_vec())
    }

    /// Atomically replaces all active segments with a single freshly compacted `.axseg` v2
    /// segment holding `retained_assertions` (used by Axiom 10 `gc_compact`).
    /// Returns `(new_segment_id, removed_segment_ids)`.
    pub fn replace_segments(
        &mut self,
        retained_assertions: &[Assertion],
        frames: Vec<FrameDescriptor>,
    ) -> Result<(Option<u64>, Vec<u64>), StorageError> {
        let old_segments = self.manifest.segments.clone();
        let mut next_manifest = self.manifest.clone();
        let new_seg_id = if retained_assertions.is_empty() {
            next_manifest.segments.clear();
            None
        } else {
            let seg_id = self.manifest.next_segment_id;
            write_segment_v2(
                &self.vfs,
                seg_id,
                retained_assertions,
                DEFAULT_BLOCK_TARGET_ENTRIES,
            )?;
            next_manifest.next_segment_id = seg_id.checked_add(1).unwrap_or(seg_id + 1);
            next_manifest.segments = vec![seg_id];
            Some(seg_id)
        };

        let checkpoint_lsn = self.wal.last_committed_lsn();
        let next_epoch = self.manifest.wal_epoch.checked_add(1).unwrap_or(1);
        next_manifest.generation = next_manifest.generation.checked_add(1).unwrap_or(1);
        next_manifest.checkpoint_lsn = checkpoint_lsn;
        next_manifest.wal_epoch = next_epoch;
        next_manifest.frames = frames;

        write_manifest(&self.vfs, &next_manifest)?;
        self.wal
            .reset_after_checkpoint(next_epoch, checkpoint_lsn)?;

        // Delete obsolete segment files strictly after the new manifest & WAL are durable.
        for &old_id in &old_segments {
            let _ = self.vfs.remove(&segment_filename(old_id));
        }
        let _ = self.vfs.sync_dir();

        self.manifest = next_manifest;
        Ok((new_seg_id, old_segments))
    }

    /// Loads and CRC32C-verifies an immutable `.axseg` segment by ID.
    pub fn read_segment(&self, segment_id: u64) -> Result<LoadedSegment, StorageError> {
        read_segment(&self.vfs, segment_id)
    }
}

fn encode_batch_payload(
    frame_id: FrameId,
    assertions: &[Assertion],
) -> Result<Vec<u8>, StorageError> {
    let mut symbols = SymbolTable::new();
    let assertion_block = encode_assertion_block(assertions, &mut symbols)?;
    let sym_block = encode_symbol_table_block(&symbols)?;

    let mut out = ByteWriter::with_capacity(16 + sym_block.len() + assertion_block.len());
    out.write_identity(frame_id.as_identity());
    out.write_bytes(&sym_block);
    out.write_bytes(&assertion_block);
    Ok(out.into_bytes())
}

fn decode_batch_payload(payload: &[u8]) -> Result<(FrameId, Vec<Assertion>), CodecError> {
    let mut reader = ByteReader::new(payload);
    let frame_id = FrameId::from_identity(reader.read_identity()?);
    let rest = reader.remaining_slice();
    let (symbols, sym_consumed) = decode_symbol_table_block(rest)?;
    let (assertions, block_consumed) = decode_assertion_block(&rest[sym_consumed..], &symbols)?;
    if sym_consumed + block_consumed != rest.len() {
        return Err(CodecError::TrailingBytes(
            rest.len() - sym_consumed - block_consumed,
        ));
    }
    Ok((frame_id, assertions))
}

fn encode_merge_payload(
    target_id: FrameId,
    imported_ids: &[AssertionId],
    resolution_assertions: &[Assertion],
) -> Result<Vec<u8>, StorageError> {
    let mut symbols = SymbolTable::new();
    let assertion_block = encode_assertion_block(resolution_assertions, &mut symbols)?;
    let sym_block = encode_symbol_table_block(&symbols)?;

    let mut out = ByteWriter::with_capacity(
        16 + 4 + imported_ids.len() * 16 + sym_block.len() + assertion_block.len(),
    );
    out.write_identity(target_id.as_identity());
    out.write_uvarint(imported_ids.len() as u64);
    for aid in imported_ids {
        out.write_identity(aid.as_identity());
    }
    out.write_bytes(&sym_block);
    out.write_bytes(&assertion_block);
    Ok(out.into_bytes())
}

fn decode_merge_payload(
    payload: &[u8],
) -> Result<(FrameId, Vec<AssertionId>, Vec<Assertion>), CodecError> {
    let mut reader = ByteReader::new(payload);
    let target_id = FrameId::from_identity(reader.read_identity()?);
    let imported_len =
        usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
    let mut imported_ids = Vec::with_capacity(imported_len);
    for _ in 0..imported_len {
        imported_ids.push(AssertionId::from_identity(reader.read_identity()?));
    }
    let rest = reader.remaining_slice();
    let (symbols, sym_consumed) = decode_symbol_table_block(rest)?;
    let (resolutions, block_consumed) = decode_assertion_block(&rest[sym_consumed..], &symbols)?;
    if sym_consumed + block_consumed != rest.len() {
        return Err(CodecError::TrailingBytes(
            rest.len() - sym_consumed - block_consumed,
        ));
    }
    Ok((target_id, imported_ids, resolutions))
}

fn cleanup_temp_files<V: Vfs>(vfs: &V) -> Result<(), StorageError> {
    let mut removed = false;
    for name in vfs.list_dir()? {
        if name.ends_with(".tmp") {
            vfs.remove(&name)?;
            removed = true;
        }
    }
    if removed {
        vfs.sync_dir()?;
    }
    Ok(())
}
