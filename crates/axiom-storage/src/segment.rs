//! Immutable Causal Segment (`.axseg`) writer and strict CRC32C-validating reader.

use std::collections::{BTreeMap, BTreeSet};

use axiom_codec::{
    ARCHETYPE_MIN_GROUP_SIZE, ArchetypeSignature, BlockDirEntry, BlockKind,
    SEG_FLAG_ARCHETYPE_PACKED, SEGMENT_FOOTER_LEN, SEGMENT_FORMAT_VERSION_V2, SEGMENT_HEADER_LEN,
    SegmentFooter, SegmentHeader, SymbolTable, archetype_signature_of, decode_archetype_block,
    decode_assertion_block, decode_block_directory, decode_symbol_table_block,
    encode_archetype_block, encode_assertion_block, encode_block_directory,
    encode_symbol_table_block,
};
use axiom_core::{Assertion, AssertionId, HlcTimestamp};

use crate::error::StorageError;
use crate::vfs::Vfs;

/// Default number of assertions packed into each `AssertionBlock` in v1 segments.
pub const DEFAULT_BLOCK_TARGET_ENTRIES: usize = 128;

/// Returns the canonical filename for `segment_id`.
pub fn segment_filename(segment_id: u64) -> String {
    format!("seg-{segment_id:016}.axseg")
}

fn segment_tmp_filename(segment_id: u64) -> String {
    format!("seg-{segment_id:016}.axseg.tmp")
}

/// Verified in-memory representation of a loaded immutable `.axseg` file (v1 or v2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSegment {
    pub header: SegmentHeader,
    pub footer: SegmentFooter,
    pub symbols: SymbolTable,
    pub block_dir: Vec<BlockDirEntry>,
    pub assertions: Vec<Assertion>,
}

impl LoadedSegment {
    /// Number of columnar `ArchetypeBlock`s inside this segment (0 for v1 segments).
    pub fn archetype_block_count(&self) -> usize {
        self.block_dir
            .iter()
            .filter(|e| e.kind == BlockKind::Archetype)
            .count()
    }
}

fn compute_hlc_bounds(assertions: &[Assertion]) -> (HlcTimestamp, HlcTimestamp) {
    let mut min_hlc = HlcTimestamp::new(u64::MAX, u32::MAX, u32::MAX);
    let mut max_hlc = HlcTimestamp::new(0, 0, 0);
    if assertions.is_empty() {
        min_hlc = HlcTimestamp::zero(0);
    } else {
        for a in assertions {
            if a.t_assert < min_hlc {
                min_hlc = a.t_assert;
            }
            if a.t_assert > max_hlc {
                max_hlc = a.t_assert;
            }
        }
    }
    (min_hlc, max_hlc)
}

/// Writes an immutable `.axseg` **v2** segment with Emergent-Shape Archetype packing:
/// assertions sharing an [`ArchetypeSignature`] with `>= 4` members are packed into
/// compressed columnar `ArchetypeBlock`s; rare/singleton shapes use `Raw` blocks.
pub fn write_segment_v2<V: Vfs>(
    vfs: &V,
    segment_id: u64,
    assertions: &[Assertion],
    block_target_entries: usize,
) -> Result<(SegmentHeader, SegmentFooter), StorageError> {
    let chunk_size = block_target_entries.max(1);
    let (min_hlc, max_hlc) = compute_hlc_bounds(assertions);
    let mut header = SegmentHeader::new(segment_id, min_hlc, max_hlc);
    header.format_version = SEGMENT_FORMAT_VERSION_V2;
    header.flags = SEG_FLAG_ARCHETYPE_PACKED;

    let mut symbols = SymbolTable::new();
    let mut groups: BTreeMap<ArchetypeSignature, Vec<Assertion>> = BTreeMap::new();
    for a in assertions {
        let sig = archetype_signature_of(a, &mut symbols);
        groups.entry(sig).or_default().push(a.clone());
    }

    let mut file_bytes = Vec::new();
    file_bytes.extend_from_slice(&header.encode());

    let mut dir_entries = Vec::new();
    let mut raw_leftovers: Vec<Assertion> = Vec::new();

    for (sig, group) in groups {
        if group.len() >= ARCHETYPE_MIN_GROUP_SIZE {
            for chunk in group.chunks(chunk_size) {
                let offset = file_bytes.len() as u64;
                let block = encode_archetype_block(&sig, chunk, &mut symbols)?;
                let len = u32::try_from(block.len()).map_err(|_| StorageError::CorruptSegment {
                    segment_id,
                    reason: "archetype block exceeds u32::MAX".to_owned(),
                })?;
                file_bytes.extend_from_slice(&block);
                dir_entries.push(BlockDirEntry {
                    offset,
                    len,
                    kind: BlockKind::Archetype,
                    entry_count: chunk.len() as u32,
                });
            }
        } else {
            raw_leftovers.extend(group);
        }
    }

    for chunk in raw_leftovers.chunks(chunk_size) {
        let offset = file_bytes.len() as u64;
        let block = encode_assertion_block(chunk, &mut symbols)?;
        let len = u32::try_from(block.len()).map_err(|_| StorageError::CorruptSegment {
            segment_id,
            reason: "raw block exceeds u32::MAX".to_owned(),
        })?;
        file_bytes.extend_from_slice(&block);
        dir_entries.push(BlockDirEntry {
            offset,
            len,
            kind: BlockKind::Raw,
            entry_count: chunk.len() as u32,
        });
    }

    let block_dir_offset = file_bytes.len() as u64;
    let dir_block = encode_block_directory(&dir_entries)?;
    file_bytes.extend_from_slice(&dir_block);

    let symbol_table_offset = file_bytes.len() as u64;
    let sym_block = encode_symbol_table_block(&symbols)?;
    file_bytes.extend_from_slice(&sym_block);

    let frontier_digest = compute_frontier_digest(assertions);
    let footer = SegmentFooter {
        block_dir_offset,
        symbol_table_offset,
        assertion_count: assertions.len() as u64,
        block_count: dir_entries.len() as u64,
        frontier_digest,
    };
    file_bytes.extend_from_slice(&footer.encode());

    let tmp_name = segment_tmp_filename(segment_id);
    let final_name = segment_filename(segment_id);
    vfs.write_all(&tmp_name, &file_bytes)?;
    vfs.sync_file(&tmp_name)?;
    vfs.rename(&tmp_name, &final_name)?;
    vfs.sync_dir()?;

    Ok((header, footer))
}

/// Writes an immutable `.axseg` segment atomically via temp-file -> `sync_file` ->
/// `rename` -> `sync_dir`.
pub fn write_segment<V: Vfs>(
    vfs: &V,
    segment_id: u64,
    assertions: &[Assertion],
    block_target_entries: usize,
) -> Result<(SegmentHeader, SegmentFooter), StorageError> {
    let chunk_size = block_target_entries.max(1);
    let mut min_hlc = HlcTimestamp::new(u64::MAX, u32::MAX, u32::MAX);
    let mut max_hlc = HlcTimestamp::new(0, 0, 0);

    if assertions.is_empty() {
        min_hlc = HlcTimestamp::zero(0);
    } else {
        for a in assertions {
            if a.t_assert < min_hlc {
                min_hlc = a.t_assert;
            }
            if a.t_assert > max_hlc {
                max_hlc = a.t_assert;
            }
        }
    }

    let header = SegmentHeader::new(segment_id, min_hlc, max_hlc);
    let mut symbols = SymbolTable::new();
    let mut file_bytes = Vec::new();
    file_bytes.extend_from_slice(&header.encode());

    let mut block_count = 0u64;
    for chunk in assertions.chunks(chunk_size) {
        let block = encode_assertion_block(chunk, &mut symbols)?;
        file_bytes.extend_from_slice(&block);
        block_count += 1;
    }

    let symbol_table_offset = file_bytes.len() as u64;
    let sym_block = encode_symbol_table_block(&symbols)?;
    file_bytes.extend_from_slice(&sym_block);

    let frontier_digest = compute_frontier_digest(assertions);
    let footer = SegmentFooter {
        block_dir_offset: 0, // reserved for v2 archetype/block directory
        symbol_table_offset,
        assertion_count: assertions.len() as u64,
        block_count,
        frontier_digest,
    };
    file_bytes.extend_from_slice(&footer.encode());

    let tmp_name = segment_tmp_filename(segment_id);
    let final_name = segment_filename(segment_id);
    vfs.write_all(&tmp_name, &file_bytes)?;
    vfs.sync_file(&tmp_name)?;
    vfs.rename(&tmp_name, &final_name)?;
    vfs.sync_dir()?;

    Ok((header, footer))
}

/// Reads and strictly validates an immutable `.axseg` segment file.
pub fn read_segment<V: Vfs>(vfs: &V, segment_id: u64) -> Result<LoadedSegment, StorageError> {
    let filename = segment_filename(segment_id);
    if !vfs.exists(&filename) {
        return Err(StorageError::MissingSegment(segment_id));
    }
    let data = vfs.read_all(&filename)?;
    let min_len = SEGMENT_HEADER_LEN + SEGMENT_FOOTER_LEN;
    if data.len() < min_len {
        return Err(StorageError::CorruptSegment {
            segment_id,
            reason: format!("file too small: {} < {min_len}", data.len()),
        });
    }

    let header = SegmentHeader::decode(&data[..SEGMENT_HEADER_LEN])?;
    if header.segment_id != segment_id {
        return Err(StorageError::CorruptSegment {
            segment_id,
            reason: format!("header segment_id mismatch: {}", header.segment_id),
        });
    }

    let footer_start = data.len() - SEGMENT_FOOTER_LEN;
    let footer = SegmentFooter::decode(&data[footer_start..])?;
    let sym_offset =
        usize::try_from(footer.symbol_table_offset).map_err(|_| StorageError::CorruptSegment {
            segment_id,
            reason: "symbol_table_offset overflow".to_owned(),
        })?;
    if sym_offset < SEGMENT_HEADER_LEN || sym_offset > footer_start {
        return Err(StorageError::CorruptSegment {
            segment_id,
            reason: format!("invalid symbol_table_offset {sym_offset}"),
        });
    }

    let (symbols, sym_consumed) = decode_symbol_table_block(&data[sym_offset..footer_start])?;
    if sym_offset + sym_consumed != footer_start {
        return Err(StorageError::CorruptSegment {
            segment_id,
            reason: "unexpected trailing bytes after SymbolTableBlock".to_owned(),
        });
    }

    let mut pos = SEGMENT_HEADER_LEN;
    let mut blocks_read = 0u64;
    let mut block_dir = Vec::new();
    let cap = usize::try_from(footer.assertion_count)
        .unwrap_or(0)
        .min(sym_offset.saturating_sub(SEGMENT_HEADER_LEN) / 16);
    let mut assertions = Vec::with_capacity(cap);

    if header.format_version == SEGMENT_FORMAT_VERSION_V2 {
        let dir_offset =
            usize::try_from(footer.block_dir_offset).map_err(|_| StorageError::CorruptSegment {
                segment_id,
                reason: "block_dir_offset overflow".to_owned(),
            })?;
        if dir_offset < SEGMENT_HEADER_LEN || dir_offset > sym_offset {
            return Err(StorageError::CorruptSegment {
                segment_id,
                reason: format!("invalid block_dir_offset {dir_offset}"),
            });
        }
        let (parsed_dir, dir_consumed) = decode_block_directory(&data[dir_offset..sym_offset])?;
        if dir_offset + dir_consumed != sym_offset {
            return Err(StorageError::CorruptSegment {
                segment_id,
                reason: "unexpected trailing bytes after BlockDirectory".to_owned(),
            });
        }
        let mut ordered_ranges: Vec<(usize, usize)> = Vec::with_capacity(parsed_dir.len());
        let mut seen_aids = BTreeSet::new();
        for entry in &parsed_dir {
            let start =
                usize::try_from(entry.offset).map_err(|_| StorageError::CorruptSegment {
                    segment_id,
                    reason: "block directory offset overflow".to_owned(),
                })?;
            let end = start.checked_add(entry.len as usize).ok_or_else(|| {
                StorageError::CorruptSegment {
                    segment_id,
                    reason: "block directory end overflow".to_owned(),
                }
            })?;
            if start < SEGMENT_HEADER_LEN || end > dir_offset {
                return Err(StorageError::CorruptSegment {
                    segment_id,
                    reason: format!("block directory range {start}..{end} out of bounds"),
                });
            }
            ordered_ranges.push((start, end));
        }
        ordered_ranges.sort_unstable();
        let mut prev_end = SEGMENT_HEADER_LEN;
        for &(start, end) in &ordered_ranges {
            if start < prev_end {
                return Err(StorageError::CorruptSegment {
                    segment_id,
                    reason: format!(
                        "overlapping block directory range {start}..{end} (prev_end={prev_end})"
                    ),
                });
            }
            prev_end = end;
        }
        for entry in &parsed_dir {
            let start = usize::try_from(entry.offset).expect("validated above");
            let end = start + entry.len as usize;
            let (batch, consumed) = match entry.kind {
                BlockKind::Raw => decode_assertion_block(&data[start..end], &symbols)?,
                BlockKind::Archetype => decode_archetype_block(&data[start..end], &symbols)?,
            };
            if consumed != entry.len as usize || batch.len() != entry.entry_count as usize {
                return Err(StorageError::CorruptSegment {
                    segment_id,
                    reason: "block directory size/count mismatch".to_owned(),
                });
            }
            for a in &batch {
                if !seen_aids.insert(a.aid) {
                    return Err(StorageError::CorruptSegment {
                        segment_id,
                        reason: format!("duplicate assertion {} in segment", a.aid),
                    });
                }
            }
            assertions.extend(batch);
            blocks_read += 1;
        }
        block_dir = parsed_dir;
    } else {
        while pos < sym_offset {
            let (batch, consumed) = decode_assertion_block(&data[pos..sym_offset], &symbols)?;
            assertions.extend(batch);
            pos += consumed;
            blocks_read += 1;
        }
    }

    if blocks_read != footer.block_count {
        return Err(StorageError::CorruptSegment {
            segment_id,
            reason: format!(
                "block_count mismatch: footer={}, actual={blocks_read}",
                footer.block_count
            ),
        });
    }
    if assertions.len() as u64 != footer.assertion_count {
        return Err(StorageError::CorruptSegment {
            segment_id,
            reason: format!(
                "assertion_count mismatch: footer={}, actual={}",
                footer.assertion_count,
                assertions.len()
            ),
        });
    }
    let digest = compute_frontier_digest(&assertions);
    if digest != footer.frontier_digest {
        return Err(StorageError::CorruptSegment {
            segment_id,
            reason: "frontier_digest mismatch".to_owned(),
        });
    }

    Ok(LoadedSegment {
        header,
        footer,
        symbols,
        block_dir,
        assertions,
    })
}

/// Computes a deterministic 32-byte digest of the segment's local causal tip set.
fn compute_frontier_digest(assertions: &[Assertion]) -> [u8; 32] {
    let mut all_ids: BTreeSet<AssertionId> = BTreeSet::new();
    let mut referenced: BTreeSet<AssertionId> = BTreeSet::new();
    for a in assertions {
        all_ids.insert(a.aid);
        for parent in a.supersedes.iter().chain(a.causes.iter()) {
            referenced.insert(*parent);
        }
    }

    let mut h1: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    let mut h2: u128 = 0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c834;
    const PRIME1: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    const PRIME2: u128 = 0x0000_0000_0100_0000_0000_0000_0000_0193;

    for tip in all_ids.difference(&referenced) {
        for &b in &tip.to_le_bytes() {
            h1 ^= u128::from(b);
            h1 = h1.wrapping_mul(PRIME1);
            h2 ^= u128::from(b.rotate_left(3));
            h2 = h2.wrapping_mul(PRIME2);
        }
    }

    let mut out = [0u8; 32];
    out[0..16].copy_from_slice(&h1.to_le_bytes());
    out[16..32].copy_from_slice(&h2.to_le_bytes());
    out
}
