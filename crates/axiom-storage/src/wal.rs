//! Crash-safe Write-Ahead Log (`.axwal`) with strict monotonic LSNs and torn-write tail truncation.

use axiom_codec::{WAL_HEADER_LEN, WalHeader, WalRecord, WalRecordKind};
use axiom_core::Identity;

use crate::error::StorageError;
use crate::vfs::Vfs;

/// Default WAL filename inside the database directory.
pub const WAL_FILENAME: &str = "axiom.axwal";
const WAL_TMP_FILENAME: &str = "axiom.axwal.tmp";

/// Output of recovering an `.axwal` log file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalRecovery {
    pub header: WalHeader,
    pub records: Vec<WalRecord>,
    pub last_lsn: u64,
    pub truncated_bytes: usize,
}

/// Append-only, CRC32C-protected Write-Ahead Log backed by a [`Vfs`].
#[derive(Debug, Clone)]
pub struct Wal<V: Vfs> {
    vfs: V,
    db_id: Identity,
    wal_epoch: u32,
    next_lsn: u64,
    poisoned: bool,
}

impl<V: Vfs> Wal<V> {
    /// Opens an existing `.axwal` (validating header, CRC32Cs, and LSN monotonicity)
    /// or creates a new one if absent.
    ///
    /// On a torn or corrupt tail record, recovery stops cleanly at the last valid record
    /// offset and durably truncates the corrupt tail (Axiom 9).
    pub fn open_or_create(
        vfs: V,
        db_id: Identity,
        default_epoch: u32,
        min_next_lsn: u64,
    ) -> Result<(Self, WalRecovery), StorageError> {
        if !vfs.exists(WAL_FILENAME) {
            let header = WalHeader::new(db_id, default_epoch);
            let encoded = header.encode();
            vfs.write_all(WAL_FILENAME, &encoded)?;
            vfs.sync_file(WAL_FILENAME)?;
            vfs.sync_dir()?;
            let wal = Self {
                vfs,
                db_id,
                wal_epoch: default_epoch,
                next_lsn: min_next_lsn.max(1),
                poisoned: false,
            };
            let recovery = WalRecovery {
                header,
                records: Vec::new(),
                last_lsn: min_next_lsn.saturating_sub(1),
                truncated_bytes: 0,
            };
            return Ok((wal, recovery));
        }

        let data = vfs.read_all(WAL_FILENAME)?;
        if data.len() < WAL_HEADER_LEN {
            return Err(StorageError::CorruptWal(format!(
                "WAL shorter than header: {} < {WAL_HEADER_LEN}",
                data.len()
            )));
        }
        let header = WalHeader::decode(&data[..WAL_HEADER_LEN])?;
        if header.db_id != db_id {
            return Err(StorageError::DbIdMismatch {
                expected: db_id.to_string(),
                found: header.db_id.to_string(),
            });
        }

        let mut offset = WAL_HEADER_LEN;
        let mut records = Vec::new();
        let mut last_lsn = 0u64;

        while offset < data.len() {
            match WalRecord::decode(&data[offset..]) {
                Ok((record, consumed)) => {
                    if !records.is_empty() && record.lsn <= last_lsn {
                        // Stop cleanly at first non-monotonic LSN tail record.
                        break;
                    }
                    last_lsn = record.lsn;
                    offset += consumed;
                    records.push(record);
                }
                Err(_) => {
                    // Torn write or corrupt tail record: stop cleanly at `offset`.
                    break;
                }
            }
        }

        let truncated_bytes = data.len().saturating_sub(offset);
        if truncated_bytes > 0 {
            vfs.truncate(WAL_FILENAME, offset as u64)?;
            vfs.sync_file(WAL_FILENAME)?;
        }

        let next_lsn = last_lsn.saturating_add(1).max(min_next_lsn).max(1);
        let wal = Self {
            vfs,
            db_id,
            wal_epoch: header.wal_epoch,
            next_lsn,
            poisoned: false,
        };
        let recovery = WalRecovery {
            header,
            records,
            last_lsn,
            truncated_bytes,
        };
        Ok((wal, recovery))
    }

    /// Strictly read-only WAL inspection: never creates or truncates `axiom.axwal`.
    /// Returns `Ok(None)` if no WAL file exists, or `Ok(Some(recovery))` with
    /// `truncated_bytes > 0` whenever a torn/corrupt tail is present.
    pub fn inspect_readonly(vfs: &V, db_id: Identity) -> Result<Option<WalRecovery>, StorageError> {
        if !vfs.exists(WAL_FILENAME) {
            return Ok(None);
        }
        let data = vfs.read_all(WAL_FILENAME)?;
        if data.len() < WAL_HEADER_LEN {
            return Err(StorageError::CorruptWal(format!(
                "WAL shorter than header: {} < {WAL_HEADER_LEN}",
                data.len()
            )));
        }
        let header = WalHeader::decode(&data[..WAL_HEADER_LEN])?;
        if header.db_id != db_id {
            return Err(StorageError::DbIdMismatch {
                expected: db_id.to_string(),
                found: header.db_id.to_string(),
            });
        }

        let mut offset = WAL_HEADER_LEN;
        let mut records = Vec::new();
        let mut last_lsn = 0u64;
        while offset < data.len() {
            match WalRecord::decode(&data[offset..]) {
                Ok((record, consumed)) => {
                    if !records.is_empty() && record.lsn <= last_lsn {
                        break;
                    }
                    last_lsn = record.lsn;
                    offset += consumed;
                    records.push(record);
                }
                Err(_) => break,
            }
        }
        let truncated_bytes = data.len().saturating_sub(offset);
        Ok(Some(WalRecovery {
            header,
            records,
            last_lsn,
            truncated_bytes,
        }))
    }

    pub const fn wal_epoch(&self) -> u32 {
        self.wal_epoch
    }

    pub const fn next_lsn(&self) -> u64 {
        self.next_lsn
    }

    pub const fn last_committed_lsn(&self) -> u64 {
        self.next_lsn.saturating_sub(1)
    }

    /// Appends and durably syncs a single `WalRecord`, returning its assigned LSN.
    pub fn append_record(
        &mut self,
        kind: WalRecordKind,
        payload: Vec<u8>,
    ) -> Result<u64, StorageError> {
        let lsns = self.append_batch(vec![(kind, payload)])?;
        Ok(lsns[0])
    }

    /// Wraps an already-inspected read-only WAL handle that forbids all mutations.
    pub fn from_readonly(vfs: V, db_id: Identity, wal_epoch: u32, next_lsn: u64) -> Self {
        Self {
            vfs,
            db_id,
            wal_epoch,
            next_lsn,
            poisoned: true,
        }
    }

    /// Group-commit: appends multiple records in one buffer write and one `sync_file()`.
    pub fn append_batch(
        &mut self,
        entries: Vec<(WalRecordKind, Vec<u8>)>,
    ) -> Result<Vec<u64>, StorageError> {
        if self.poisoned {
            return Err(StorageError::CorruptWal(
                "WAL handle is poisoned or read-only; reopen store to recover".to_owned(),
            ));
        }
        if entries.is_empty() {
            return Ok(Vec::new());
        }

        let mut buf = Vec::new();
        let mut assigned_lsns = Vec::with_capacity(entries.len());
        let mut candidate_lsn = self.next_lsn;

        for (kind, payload) in entries {
            let rec = WalRecord {
                kind,
                lsn: candidate_lsn,
                payload,
            };
            let encoded = rec.encode()?;
            buf.extend_from_slice(&encoded);
            assigned_lsns.push(candidate_lsn);
            candidate_lsn = candidate_lsn
                .checked_add(1)
                .ok_or_else(|| StorageError::CorruptWal("LSN u64 overflow".to_owned()))?;
        }

        if let Err(e) = self.vfs.append(WAL_FILENAME, &buf) {
            self.poisoned = true;
            return Err(e);
        }
        if let Err(e) = self.vfs.sync_file(WAL_FILENAME) {
            self.poisoned = true;
            return Err(e);
        }
        self.next_lsn = candidate_lsn;
        Ok(assigned_lsns)
    }

    /// Rotates `.axwal` atomically after a checkpoint/segment seal using
    /// temp-file -> `sync_file` -> atomic `rename` -> `sync_dir`.
    pub fn reset_after_checkpoint(
        &mut self,
        new_epoch: u32,
        checkpoint_lsn: u64,
    ) -> Result<(), StorageError> {
        if self.poisoned {
            return Err(StorageError::CorruptWal(
                "WAL handle is poisoned or read-only; reopen store to recover".to_owned(),
            ));
        }
        let header = WalHeader::new(self.db_id, new_epoch);
        let mut initial = header.encode().to_vec();
        let marker_lsn = checkpoint_lsn
            .checked_add(1)
            .ok_or_else(|| StorageError::CorruptWal("checkpoint LSN u64 overflow".to_owned()))?;
        let marker = WalRecord {
            kind: WalRecordKind::CheckpointMarker,
            lsn: marker_lsn,
            payload: checkpoint_lsn.to_le_bytes().to_vec(),
        };
        initial.extend_from_slice(&marker.encode()?);

        self.vfs.write_all(WAL_TMP_FILENAME, &initial)?;
        self.vfs.sync_file(WAL_TMP_FILENAME)?;
        self.vfs.rename(WAL_TMP_FILENAME, WAL_FILENAME)?;
        // Commit in-memory epoch/next_lsn immediately after rename succeeds so a subsequent
        // sync_dir error cannot cause duplicate LSN assignments on the already-rotated WAL.
        self.wal_epoch = new_epoch;
        self.next_lsn = marker_lsn.saturating_add(1);
        self.vfs.sync_dir()?;
        Ok(())
    }
}
