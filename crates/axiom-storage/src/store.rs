//! Unified `StorageManager` orchestrating `.axman`, `.axseg`, and `.axwal`.

use axiom_codec::{
    ByteReader, ByteWriter, CodecError, SymbolTable, WalRecordKind, decode_assertion_block,
    decode_symbol_table_block, encode_assertion_block, encode_symbol_table_block,
};
use axiom_core::{Assertion, AssertionId, FrameId, Identity, PolicyId};

use crate::blob::BlobStore;
use crate::error::StorageError;
use crate::manifest::{FrameDescriptor, Manifest, load_latest_manifest, write_manifest};
use crate::segment::{
    DEFAULT_BLOCK_TARGET_ENTRIES, LoadedSegment, read_segment, segment_filename, write_segment_v2,
};
use crate::vfs::Vfs;
use crate::wal::{Wal, WalRecovery};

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

/// Decoded compact fork recovered from a `WalRecordKind::FrameFork` record (50–58 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveredFork {
    pub lsn: u64,
    pub fid: FrameId,
    pub base: FrameId,
    pub valid_at: Option<i64>,
    pub policy: PolicyId,
    pub read_only: bool,
}

/// Chronologically ordered WAL operation recovered during startup replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveredWalOp {
    BatchCommit(RecoveredBatch),
    FrameCreate(FrameDescriptor),
    FrameFork(RecoveredFork),
    FrameMerge(RecoveredMerge),
    FrameDrop(FrameId),
}

/// Summary returned by multi-segment merge compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionReport {
    pub segments_before: usize,
    pub segments_after: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub assertions_retained: usize,
    pub blobs_reclaimed: usize,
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
    pub replayed_ops: Vec<RecoveredWalOp>,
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
                let existing_data = vfs
                    .list_dir()?
                    .into_iter()
                    .any(|n| n.ends_with(".axseg") || n.ends_with(".axwal"));
                if existing_data {
                    return Err(StorageError::CorruptManifest(
                        "missing .axman manifest in directory containing existing .axseg/.axwal data"
                            .to_owned(),
                    ));
                }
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
        let recovered = Self::decode_wal_recovery(&manifest, segments, wal_recovery)?;
        Ok((Self { vfs, manifest, wal }, recovered))
    }

    /// Strictly read-only open: never deletes `.tmp` files, never creates/writes manifests or WAL,
    /// and never truncates corrupt WAL tails. Returns a poisoned WAL handle forbidding writes.
    pub fn open_readonly(
        vfs: V,
        db_id: Identity,
    ) -> Result<(Self, RecoveredStorage), StorageError> {
        let manifest = load_latest_manifest(&vfs)?.ok_or_else(|| {
            StorageError::CorruptManifest("no valid .axman manifest found".to_owned())
        })?;
        if manifest.db_id != db_id {
            return Err(StorageError::DbIdMismatch {
                expected: db_id.to_string(),
                found: manifest.db_id.to_string(),
            });
        }
        let mut segments = Vec::with_capacity(manifest.segments.len());
        for &seg_id in &manifest.segments {
            segments.push(read_segment(&vfs, seg_id)?);
        }
        let wal_recovery = match Wal::inspect_readonly(&vfs, db_id)? {
            Some(r) => r,
            None => WalRecovery {
                header: axiom_codec::WalHeader::new(db_id, manifest.wal_epoch),
                records: Vec::new(),
                last_lsn: manifest.checkpoint_lsn,
                truncated_bytes: 0,
            },
        };
        let wal = Wal::from_readonly(
            vfs.clone(),
            db_id,
            wal_recovery.header.wal_epoch,
            wal_recovery
                .last_lsn
                .saturating_add(1)
                .max(manifest.checkpoint_lsn.saturating_add(1))
                .max(1),
        );
        let recovered = Self::decode_wal_recovery(&manifest, segments, wal_recovery)?;
        Ok((Self { vfs, manifest, wal }, recovered))
    }

    fn decode_wal_recovery(
        manifest: &Manifest,
        segments: Vec<LoadedSegment>,
        wal_recovery: WalRecovery,
    ) -> Result<RecoveredStorage, StorageError> {
        if wal_recovery.header.wal_epoch < manifest.wal_epoch {
            return Err(StorageError::CorruptWal(format!(
                "WAL epoch {} regressed behind manifest epoch {}",
                wal_recovery.header.wal_epoch, manifest.wal_epoch
            )));
        }
        let mut replayed_batches = Vec::new();
        let mut replayed_frames = Vec::new();
        let mut replayed_merges = Vec::new();
        let mut replayed_drops = Vec::new();
        let mut replayed_ops = Vec::new();
        for rec in wal_recovery.records {
            if rec.lsn <= manifest.checkpoint_lsn {
                continue;
            }
            match rec.kind {
                WalRecordKind::BatchCommit => {
                    let (frame_id, assertions) = decode_batch_payload(&rec.payload)?;
                    let batch = RecoveredBatch {
                        lsn: rec.lsn,
                        frame_id,
                        assertions,
                    };
                    replayed_ops.push(RecoveredWalOp::BatchCommit(batch.clone()));
                    replayed_batches.push(batch);
                }
                WalRecordKind::FrameCreate => {
                    let mut reader = ByteReader::new(&rec.payload);
                    let desc = FrameDescriptor::decode_from(&mut reader)?;
                    reader.finish_exact()?;
                    replayed_ops.push(RecoveredWalOp::FrameCreate(desc.clone()));
                    replayed_frames.push(desc);
                }
                WalRecordKind::FrameFork => {
                    let fork = decode_fork_payload(rec.lsn, &rec.payload)?;
                    replayed_ops.push(RecoveredWalOp::FrameFork(fork));
                }
                WalRecordKind::FrameMerge => {
                    let (target_id, imported_ids, resolution_assertions) =
                        decode_merge_payload(&rec.payload)?;
                    let merge = RecoveredMerge {
                        lsn: rec.lsn,
                        target_id,
                        imported_ids,
                        resolution_assertions,
                    };
                    replayed_ops.push(RecoveredWalOp::FrameMerge(merge.clone()));
                    replayed_merges.push(merge);
                }
                WalRecordKind::FrameDrop => {
                    let mut reader = ByteReader::new(&rec.payload);
                    let fid = FrameId::from_identity(reader.read_identity()?);
                    reader.finish_exact()?;
                    replayed_ops.push(RecoveredWalOp::FrameDrop(fid));
                    replayed_drops.push(fid);
                }
                WalRecordKind::CheckpointMarker => {
                    // Checkpoint marker record handled cleanly during replay.
                }
            }
        }

        Ok(RecoveredStorage {
            manifest: manifest.clone(),
            segments,
            replayed_batches,
            replayed_frames,
            replayed_merges,
            replayed_drops,
            replayed_ops,
            wal_truncated_bytes: wal_recovery.truncated_bytes,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn vfs(&self) -> &V {
        &self.vfs
    }

    /// Returns a content-addressed `.axblob` store backed by this manager's `Vfs`.
    pub fn blob_store(&self) -> BlobStore<V> {
        BlobStore::new(self.vfs.clone())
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

    /// Durably appends a compact `FrameFork` record (50–58 bytes instead of full tip lists).
    pub fn commit_frame_fork(
        &mut self,
        fid: FrameId,
        base: FrameId,
        policy: PolicyId,
        valid_at: Option<i64>,
        read_only: bool,
    ) -> Result<u64, StorageError> {
        let (kind, payload) = encode_fork_wal_entry(fid, base, policy, valid_at, read_only);
        self.wal.append_record(kind, payload)
    }

    /// Group-commits multiple pre-encoded WAL entries in a single append and `sync_file()`.
    pub fn commit_wal_entries(
        &mut self,
        entries: Vec<(WalRecordKind, Vec<u8>)>,
    ) -> Result<Vec<u64>, StorageError> {
        self.wal.append_batch(entries)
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
        next_manifest.next_segment_id = seg_id
            .checked_add(1)
            .ok_or_else(|| StorageError::CorruptManifest("segment id overflow".to_owned()))?;
        next_manifest.segments.push(seg_id);
        next_manifest.frames = frames;

        write_manifest(&self.vfs, &next_manifest)?;
        self.manifest = next_manifest;
        self.wal
            .reset_after_checkpoint(next_epoch, checkpoint_lsn)?;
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
            next_manifest.next_segment_id = seg_id
                .checked_add(1)
                .ok_or_else(|| StorageError::CorruptManifest("segment id overflow".to_owned()))?;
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
        self.manifest = next_manifest;
        self.wal
            .reset_after_checkpoint(next_epoch, checkpoint_lsn)?;

        // Delete obsolete segment files strictly after the new manifest & WAL are durable.
        for &old_id in &old_segments {
            let _ = self.vfs.remove(&segment_filename(old_id));
        }
        let _ = self.vfs.sync_dir();

        Ok((new_seg_id, old_segments))
    }

    /// Compacts multiple immutable `.axseg` segments into a single unified `.axseg` v2
    /// segment with a fresh deduplicated `SymbolTable` and emergent archetypes.
    ///
    /// Returns a no-op report when `segments.len() <= 1`.
    pub fn compact_segments(
        &mut self,
        live_assertions: &[Assertion],
        frames: Vec<FrameDescriptor>,
    ) -> Result<CompactionReport, StorageError> {
        let segments_before = self.manifest.segments.len();
        let bytes_before: u64 = self
            .manifest
            .segments
            .iter()
            .map(|&id| self.vfs.file_len(&segment_filename(id)).unwrap_or(0))
            .sum();
        if segments_before <= 1 {
            return Ok(CompactionReport {
                segments_before,
                segments_after: segments_before,
                bytes_before,
                bytes_after: bytes_before,
                assertions_retained: live_assertions.len(),
                blobs_reclaimed: 0,
            });
        }
        let (new_seg_id, _) = self.replace_segments(live_assertions, frames)?;
        let bytes_after = new_seg_id
            .map(|id| self.vfs.file_len(&segment_filename(id)).unwrap_or(0))
            .unwrap_or(0);
        Ok(CompactionReport {
            segments_before,
            segments_after: usize::from(new_seg_id.is_some()),
            bytes_before,
            bytes_after,
            assertions_retained: live_assertions.len(),
            blobs_reclaimed: 0,
        })
    }

    /// Loads and CRC32C-verifies an immutable `.axseg` segment by ID.
    pub fn read_segment(&self, segment_id: u64) -> Result<LoadedSegment, StorageError> {
        read_segment(&self.vfs, segment_id)
    }
}

/// Encodes a `BatchCommit` WAL entry ready for [`StorageManager::commit_wal_entries`].
pub fn encode_batch_wal_entry(
    frame_id: FrameId,
    assertions: &[Assertion],
) -> Result<(WalRecordKind, Vec<u8>), StorageError> {
    Ok((
        WalRecordKind::BatchCommit,
        encode_batch_payload(frame_id, assertions)?,
    ))
}

/// Encodes a compact 50–58 byte `FrameFork` WAL entry ready for [`StorageManager::commit_wal_entries`].
pub fn encode_fork_wal_entry(
    fid: FrameId,
    base: FrameId,
    policy: PolicyId,
    valid_at: Option<i64>,
    read_only: bool,
) -> (WalRecordKind, Vec<u8>) {
    let mut out = ByteWriter::with_capacity(58);
    out.write_identity(fid.as_identity());
    out.write_identity(base.as_identity());
    out.write_identity(policy.as_identity());
    match valid_at {
        Some(ts) => {
            out.write_u8(1);
            out.write_i64_le(ts);
        }
        None => out.write_u8(0),
    }
    out.write_u8(u8::from(read_only));
    (WalRecordKind::FrameFork, out.into_bytes())
}

/// Encodes a `FrameMerge` WAL entry ready for [`StorageManager::commit_wal_entries`].
pub fn encode_merge_wal_entry(
    target_id: FrameId,
    imported_ids: &[AssertionId],
    resolution_assertions: &[Assertion],
) -> Result<(WalRecordKind, Vec<u8>), StorageError> {
    Ok((
        WalRecordKind::FrameMerge,
        encode_merge_payload(target_id, imported_ids, resolution_assertions)?,
    ))
}

/// Encodes a `FrameDrop` WAL entry ready for [`StorageManager::commit_wal_entries`].
pub fn encode_drop_wal_entry(fid: FrameId) -> (WalRecordKind, Vec<u8>) {
    (WalRecordKind::FrameDrop, fid.to_le_bytes().to_vec())
}

fn decode_fork_payload(lsn: u64, payload: &[u8]) -> Result<RecoveredFork, CodecError> {
    let mut reader = ByteReader::new(payload);
    let fid = FrameId::from_identity(reader.read_identity()?);
    let base = FrameId::from_identity(reader.read_identity()?);
    let policy = PolicyId::from_identity(reader.read_identity()?);
    let valid_at = match reader.read_u8()? {
        0 => None,
        1 => Some(reader.read_i64_le()?),
        other => {
            return Err(CodecError::InvalidTag {
                context: "frame_fork_valid_at_opt",
                tag: other,
            });
        }
    };
    let read_only = match reader.read_u8()? {
        0 => false,
        1 => true,
        other => {
            return Err(CodecError::InvalidTag {
                context: "frame_fork_read_only",
                tag: other,
            });
        }
    };
    reader.finish_exact()?;
    Ok(RecoveredFork {
        lsn,
        fid,
        base,
        valid_at,
        policy,
        read_only,
    })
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
    reader.checked_capacity(imported_len, 16)?;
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
