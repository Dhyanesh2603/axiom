//! Canonical zero-copy binary codec, CRC32C framing, interned [`SymbolTable`],
//! and `.axwal` / `.axseg` wire structures for **Axiom**.

pub mod assertion;
pub mod atom;
pub mod crc32c;
pub mod cursor;
pub mod error;
pub mod format;
pub mod symbol;
pub mod varint;

pub use assertion::{
    decode_assertion, decode_assertion_block, encode_assertion, encode_assertion_block,
};
pub use atom::{decode_atom, encode_atom};
pub use crc32c::{crc32c, crc32c_append};
pub use cursor::{ByteReader, ByteWriter};
pub use error::CodecError;
pub use format::{
    SEGMENT_FOOTER_LEN, SEGMENT_FOOTER_MAGIC, SEGMENT_FORMAT_VERSION, SEGMENT_HEADER_LEN,
    SEGMENT_HEADER_MAGIC, SegmentFooter, SegmentHeader, WAL_FORMAT_VERSION, WAL_HEADER_LEN,
    WAL_HEADER_MAGIC, WalHeader, WalRecord, WalRecordKind,
};
pub use symbol::{SymbolId, SymbolTable, decode_symbol_table_block, encode_symbol_table_block};
pub use varint::{decode_uvarint, encode_uvarint};
