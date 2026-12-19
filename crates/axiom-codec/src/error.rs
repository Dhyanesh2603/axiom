use std::fmt;

use axiom_core::AxiomError;

use crate::symbol::SymbolId;

/// Errors returned during binary encoding, decoding, or framing validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// Input buffer ended before the expected field completed.
    UnexpectedEof { needed: usize, remaining: usize },
    /// File header or footer magic bytes did not match.
    InvalidMagic { expected: [u8; 4], found: [u8; 4] },
    /// Unsupported binary format version.
    UnsupportedVersion { expected: u16, found: u16 },
    /// CRC32C integrity check failed (torn write or bit corruption).
    ChecksumMismatch { expected: u32, found: u32 },
    /// Malformed, overflowing (>u64), >10-byte, or non-minimal LEB128 varint.
    InvalidVarint,
    /// Unknown enum tag or boolean byte outside `0|1`.
    InvalidTag { context: &'static str, tag: u8 },
    /// Invalid UTF-8 payload in a string atom or symbol label.
    InvalidUtf8,
    /// Encoded bindings, supersedes, or causes were not strictly sorted ascending.
    NonCanonicalOrder { context: &'static str },
    /// Referenced interned `SymbolId` was absent from the `SymbolTable`.
    UnknownSymbol(SymbolId),
    /// Duplicate `SymbolId` or `Identity` inside a `SymbolTableBlock`.
    DuplicateSymbol(SymbolId),
    /// Extra unexpected bytes remained after decoding a fixed/framed record.
    TrailingBytes(usize),
    /// Length field exceeded `u32::MAX` or did not match actual framed payload size.
    LengthOverflow,
    /// Decoded assertion failed `axiom-core` local invariant checks.
    Core(AxiomError),
}

impl From<AxiomError> for CodecError {
    fn from(err: AxiomError) -> Self {
        Self::Core(err)
    }
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof { needed, remaining } => {
                write!(
                    f,
                    "unexpected EOF: needed {needed} byte(s), only {remaining} remaining"
                )
            }
            Self::InvalidMagic { expected, found } => {
                write!(f, "invalid magic: expected {expected:?}, found {found:?}")
            }
            Self::UnsupportedVersion { expected, found } => {
                write!(
                    f,
                    "unsupported format version: expected {expected}, found {found}"
                )
            }
            Self::ChecksumMismatch { expected, found } => {
                write!(
                    f,
                    "checksum mismatch: expected 0x{expected:08x}, found 0x{found:08x}"
                )
            }
            Self::InvalidVarint => write!(f, "invalid or non-minimal LEB128 uvarint"),
            Self::InvalidTag { context, tag } => {
                write!(f, "invalid {context} tag: {tag}")
            }
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 string bytes"),
            Self::NonCanonicalOrder { context } => {
                write!(f, "non-canonical ordering in {context}")
            }
            Self::UnknownSymbol(sym) => write!(f, "unknown symbol id: {}", sym.0),
            Self::DuplicateSymbol(sym) => write!(f, "duplicate symbol entry: {}", sym.0),
            Self::TrailingBytes(n) => write!(f, "unexpected {n} trailing byte(s)"),
            Self::LengthOverflow => write!(f, "frame length overflow or mismatch"),
            Self::Core(err) => write!(f, "core validation error: {err}"),
        }
    }
}

impl std::error::Error for CodecError {}
