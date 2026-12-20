//! Fixed-layout headers, records, and footers matching `docs/04-v1-implementation-plan.md`.

use axiom_core::{HlcTimestamp, Identity};

use crate::crc32c::crc32c;
use crate::cursor::{ByteReader, ByteWriter};
use crate::error::CodecError;

pub const WAL_HEADER_MAGIC: [u8; 4] = *b"AXWL";
pub const WAL_FORMAT_VERSION: u16 = 1;
pub const WAL_HEADER_LEN: usize = 32;

pub const SEGMENT_HEADER_MAGIC: [u8; 4] = *b"AXSG";
pub const SEGMENT_FOOTER_MAGIC: [u8; 4] = *b"GSAX";
pub const SEGMENT_FORMAT_VERSION: u16 = 1;
pub const SEGMENT_FORMAT_VERSION_V2: u16 = 2;
pub const SEG_FLAG_ARCHETYPE_PACKED: u16 = 1 << 0;
pub const SEGMENT_HEADER_LEN: usize = 64;
pub const SEGMENT_FOOTER_LEN: usize = 72;

/// Fixed 32-byte header at the start of every `.axwal` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalHeader {
    pub format_version: u16,
    pub flags: u16,
    pub db_id: Identity,
    pub wal_epoch: u32,
}

impl WalHeader {
    pub fn new(db_id: Identity, wal_epoch: u32) -> Self {
        Self {
            format_version: WAL_FORMAT_VERSION,
            flags: 0,
            db_id,
            wal_epoch,
        }
    }

    pub fn encode(&self) -> [u8; WAL_HEADER_LEN] {
        let mut out = ByteWriter::with_capacity(WAL_HEADER_LEN);
        out.write_bytes(&WAL_HEADER_MAGIC);
        out.write_u16_le(self.format_version);
        out.write_u16_le(self.flags);
        out.write_identity(self.db_id);
        out.write_u32_le(self.wal_epoch);
        let crc = crc32c(out.as_slice());
        out.write_u32_le(crc);
        out.into_bytes()
            .try_into()
            .expect("WalHeader must be exactly 32 bytes")
    }

    pub fn decode(input: &[u8]) -> Result<Self, CodecError> {
        if input.len() < WAL_HEADER_LEN {
            return Err(CodecError::UnexpectedEof {
                needed: WAL_HEADER_LEN,
                remaining: input.len(),
            });
        }
        let header_slice = &input[..WAL_HEADER_LEN];
        let computed = crc32c(&header_slice[..28]);
        let mut reader = ByteReader::new(header_slice);
        let magic = reader.read_exact::<4>()?;
        if magic != WAL_HEADER_MAGIC {
            return Err(CodecError::InvalidMagic {
                expected: WAL_HEADER_MAGIC,
                found: magic,
            });
        }
        let format_version = reader.read_u16_le()?;
        if format_version != WAL_FORMAT_VERSION {
            return Err(CodecError::UnsupportedVersion {
                expected: WAL_FORMAT_VERSION,
                found: format_version,
            });
        }
        let flags = reader.read_u16_le()?;
        let db_id = reader.read_identity()?;
        let wal_epoch = reader.read_u32_le()?;
        let stored_crc = reader.read_u32_le()?;
        if stored_crc != computed {
            return Err(CodecError::ChecksumMismatch {
                expected: computed,
                found: stored_crc,
            });
        }
        Ok(Self {
            format_version,
            flags,
            db_id,
            wal_epoch,
        })
    }
}

/// Discriminant for framed `.axwal` records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WalRecordKind {
    BatchCommit = 1,
    FrameCreate = 2,
    FrameMerge = 3,
    CheckpointMarker = 4,
    FrameDrop = 5,
    FrameFork = 6,
}

impl WalRecordKind {
    pub fn from_u8(tag: u8) -> Result<Self, CodecError> {
        match tag {
            1 => Ok(Self::BatchCommit),
            2 => Ok(Self::FrameCreate),
            3 => Ok(Self::FrameMerge),
            4 => Ok(Self::CheckpointMarker),
            5 => Ok(Self::FrameDrop),
            6 => Ok(Self::FrameFork),
            other => Err(CodecError::InvalidTag {
                context: "wal_record_kind",
                tag: other,
            }),
        }
    }
}

/// Framed CRC32C-protected record inside an `.axwal` log:
/// `record_len: u32 | record_kind: u8 | lsn: u64 | payload | record_crc32c: u32`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalRecord {
    pub kind: WalRecordKind,
    pub lsn: u64,
    pub payload: Vec<u8>,
}

impl WalRecord {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        let mut body = ByteWriter::with_capacity(9 + self.payload.len());
        body.write_u8(self.kind as u8);
        body.write_u64_le(self.lsn);
        body.write_bytes(&self.payload);

        let body_bytes = body.into_bytes();
        let record_len = u32::try_from(body_bytes.len()).map_err(|_| CodecError::LengthOverflow)?;
        let crc = crc32c(&body_bytes);

        let mut out = ByteWriter::with_capacity(8 + body_bytes.len());
        out.write_u32_le(record_len);
        out.write_bytes(&body_bytes);
        out.write_u32_le(crc);
        Ok(out.into_bytes())
    }

    /// Decodes one `WalRecord` from the front of `input`, returning `(record, bytes_consumed)`.
    pub fn decode(input: &[u8]) -> Result<(Self, usize), CodecError> {
        let mut reader = ByteReader::new(input);
        let record_len = reader.read_u32_le()? as usize;
        let body_bytes = reader.read_slice(record_len)?;
        let stored_crc = reader.read_u32_le()?;
        let computed = crc32c(body_bytes);
        if stored_crc != computed {
            return Err(CodecError::ChecksumMismatch {
                expected: computed,
                found: stored_crc,
            });
        }

        let mut body = ByteReader::new(body_bytes);
        let kind = WalRecordKind::from_u8(body.read_u8()?)?;
        let lsn = body.read_u64_le()?;
        let payload = body.remaining_slice().to_vec();

        Ok((Self { kind, lsn, payload }, reader.position()))
    }
}

/// Fixed 64-byte header at the start of every `.axseg` immutable causal segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentHeader {
    pub format_version: u16,
    pub flags: u16,
    pub segment_id: u64,
    pub min_hlc: HlcTimestamp,
    pub max_hlc: HlcTimestamp,
}

impl SegmentHeader {
    pub fn new(segment_id: u64, min_hlc: HlcTimestamp, max_hlc: HlcTimestamp) -> Self {
        Self {
            format_version: SEGMENT_FORMAT_VERSION,
            flags: 0,
            segment_id,
            min_hlc,
            max_hlc,
        }
    }

    pub fn encode(&self) -> [u8; SEGMENT_HEADER_LEN] {
        let mut out = ByteWriter::with_capacity(SEGMENT_HEADER_LEN);
        out.write_bytes(&SEGMENT_HEADER_MAGIC);
        out.write_u16_le(self.format_version);
        out.write_u16_le(self.flags);
        out.write_u64_le(self.segment_id);
        out.write_hlc(self.min_hlc);
        out.write_hlc(self.max_hlc);
        out.write_bytes(&[0u8; 12]); // reserved zero bytes for v2 metadata
        let crc = crc32c(out.as_slice());
        out.write_u32_le(crc);
        out.into_bytes()
            .try_into()
            .expect("SegmentHeader must be exactly 64 bytes")
    }

    pub fn decode(input: &[u8]) -> Result<Self, CodecError> {
        if input.len() < SEGMENT_HEADER_LEN {
            return Err(CodecError::UnexpectedEof {
                needed: SEGMENT_HEADER_LEN,
                remaining: input.len(),
            });
        }
        let slice = &input[..SEGMENT_HEADER_LEN];
        let computed = crc32c(&slice[..60]);
        let mut reader = ByteReader::new(slice);
        let magic = reader.read_exact::<4>()?;
        if magic != SEGMENT_HEADER_MAGIC {
            return Err(CodecError::InvalidMagic {
                expected: SEGMENT_HEADER_MAGIC,
                found: magic,
            });
        }
        let format_version = reader.read_u16_le()?;
        if format_version != SEGMENT_FORMAT_VERSION && format_version != SEGMENT_FORMAT_VERSION_V2 {
            return Err(CodecError::UnsupportedVersion {
                expected: SEGMENT_FORMAT_VERSION_V2,
                found: format_version,
            });
        }
        let flags = reader.read_u16_le()?;
        let segment_id = reader.read_u64_le()?;
        let min_hlc = reader.read_hlc()?;
        let max_hlc = reader.read_hlc()?;
        let _reserved = reader.read_exact::<12>()?;
        let stored_crc = reader.read_u32_le()?;
        if stored_crc != computed {
            return Err(CodecError::ChecksumMismatch {
                expected: computed,
                found: stored_crc,
            });
        }
        Ok(Self {
            format_version,
            flags,
            segment_id,
            min_hlc,
            max_hlc,
        })
    }
}

/// Fixed 72-byte footer at the end of every `.axseg` immutable causal segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentFooter {
    pub block_dir_offset: u64,
    pub symbol_table_offset: u64,
    pub assertion_count: u64,
    pub block_count: u64,
    pub frontier_digest: [u8; 32],
}

impl SegmentFooter {
    pub fn encode(&self) -> [u8; SEGMENT_FOOTER_LEN] {
        let mut out = ByteWriter::with_capacity(SEGMENT_FOOTER_LEN);
        out.write_u64_le(self.block_dir_offset);
        out.write_u64_le(self.symbol_table_offset);
        out.write_u64_le(self.assertion_count);
        out.write_u64_le(self.block_count);
        out.write_bytes(&self.frontier_digest);
        let crc = crc32c(out.as_slice());
        out.write_u32_le(crc);
        out.write_bytes(&SEGMENT_FOOTER_MAGIC);
        out.into_bytes()
            .try_into()
            .expect("SegmentFooter must be exactly 72 bytes")
    }

    pub fn decode(input: &[u8]) -> Result<Self, CodecError> {
        if input.len() < SEGMENT_FOOTER_LEN {
            return Err(CodecError::UnexpectedEof {
                needed: SEGMENT_FOOTER_LEN,
                remaining: input.len(),
            });
        }
        let slice = &input[..SEGMENT_FOOTER_LEN];
        let computed = crc32c(&slice[..64]);
        let mut reader = ByteReader::new(slice);
        let block_dir_offset = reader.read_u64_le()?;
        let symbol_table_offset = reader.read_u64_le()?;
        let assertion_count = reader.read_u64_le()?;
        let block_count = reader.read_u64_le()?;
        let frontier_digest = reader.read_exact::<32>()?;
        let stored_crc = reader.read_u32_le()?;
        let trailing_magic = reader.read_exact::<4>()?;
        if trailing_magic != SEGMENT_FOOTER_MAGIC {
            return Err(CodecError::InvalidMagic {
                expected: SEGMENT_FOOTER_MAGIC,
                found: trailing_magic,
            });
        }
        if stored_crc != computed {
            return Err(CodecError::ChecksumMismatch {
                expected: computed,
                found: stored_crc,
            });
        }
        Ok(Self {
            block_dir_offset,
            symbol_table_offset,
            assertion_count,
            block_count,
            frontier_digest,
        })
    }
}

/// Discriminant for data blocks listed in a v2 `.axseg` `BlockDirectory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BlockKind {
    Raw = 1,
    Archetype = 2,
}

impl BlockKind {
    pub fn from_u8(tag: u8) -> Result<Self, CodecError> {
        match tag {
            1 => Ok(Self::Raw),
            2 => Ok(Self::Archetype),
            other => Err(CodecError::InvalidTag {
                context: "block_kind",
                tag: other,
            }),
        }
    }
}

/// Single entry inside a v2 `.axseg` CRC32C-framed `BlockDirectory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockDirEntry {
    pub offset: u64,
    pub len: u32,
    pub kind: BlockKind,
    pub entry_count: u32,
}

/// Encodes a v2 `.axseg` `BlockDirectory`:
/// `dir_len: u32 | count: u32 | entries* | dir_crc32c: u32`.
pub fn encode_block_directory(entries: &[BlockDirEntry]) -> Result<Vec<u8>, CodecError> {
    let mut body = ByteWriter::new();
    let count = u32::try_from(entries.len()).map_err(|_| CodecError::LengthOverflow)?;
    body.write_u32_le(count);
    for entry in entries {
        body.write_u64_le(entry.offset);
        body.write_u32_le(entry.len);
        body.write_u8(entry.kind as u8);
        body.write_u32_le(entry.entry_count);
    }
    let body_bytes = body.into_bytes();
    let dir_len = u32::try_from(body_bytes.len()).map_err(|_| CodecError::LengthOverflow)?;
    let crc = crc32c(&body_bytes);

    let mut out = ByteWriter::with_capacity(8 + body_bytes.len());
    out.write_u32_le(dir_len);
    out.write_bytes(&body_bytes);
    out.write_u32_le(crc);
    Ok(out.into_bytes())
}

/// Decodes and CRC32C-verifies a v2 `.axseg` `BlockDirectory`.
pub fn decode_block_directory(input: &[u8]) -> Result<(Vec<BlockDirEntry>, usize), CodecError> {
    let mut reader = ByteReader::new(input);
    let dir_len = reader.read_u32_le()? as usize;
    let body_bytes = reader.read_slice(dir_len)?;
    let stored_crc = reader.read_u32_le()?;
    let computed_crc = crc32c(body_bytes);
    if stored_crc != computed_crc {
        return Err(CodecError::ChecksumMismatch {
            expected: computed_crc,
            found: stored_crc,
        });
    }
    let mut body = ByteReader::new(body_bytes);
    let count = body.read_u32_le()? as usize;
    body.checked_capacity(count, 17)?;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let offset = body.read_u64_le()?;
        let len = body.read_u32_le()?;
        let kind = BlockKind::from_u8(body.read_u8()?)?;
        let entry_count = body.read_u32_le()?;
        entries.push(BlockDirEntry {
            offset,
            len,
            kind,
            entry_count,
        });
    }
    body.finish_exact()?;
    Ok((entries, reader.position()))
}
