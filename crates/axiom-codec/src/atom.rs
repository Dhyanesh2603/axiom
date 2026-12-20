//! Canonical binary encoding for [`Atom`] and all 10 [`Literal`] variants.

use axiom_core::{Atom, CanonicalF32, CanonicalF64, Literal};

use crate::cursor::{ByteReader, ByteWriter};
use crate::error::CodecError;

pub const TAG_REF: u8 = 0;
pub const TAG_NULL: u8 = 1;
pub const TAG_BOOL: u8 = 2;
pub const TAG_INT64: u8 = 3;
pub const TAG_UINT64: u8 = 4;
pub const TAG_FLOAT64: u8 = 5;
pub const TAG_DECIMAL128: u8 = 6;
pub const TAG_TIMESTAMP: u8 = 7;
pub const TAG_UTF8: u8 = 8;
pub const TAG_BYTES: u8 = 9;
pub const TAG_VEC_F32: u8 = 10;
pub const TAG_BLOB_REF: u8 = 11;

/// Returns the canonical wire tag (`0..=11`) for `atom`.
#[inline]
pub const fn atom_tag(atom: &Atom) -> u8 {
    match atom {
        Atom::Ref(_) => TAG_REF,
        Atom::Lit(Literal::Null) => TAG_NULL,
        Atom::Lit(Literal::Bool(_)) => TAG_BOOL,
        Atom::Lit(Literal::Int64(_)) => TAG_INT64,
        Atom::Lit(Literal::UInt64(_)) => TAG_UINT64,
        Atom::Lit(Literal::Float64(_)) => TAG_FLOAT64,
        Atom::Lit(Literal::Decimal128(_)) => TAG_DECIMAL128,
        Atom::Lit(Literal::Timestamp(_)) => TAG_TIMESTAMP,
        Atom::Lit(Literal::Utf8(_)) => TAG_UTF8,
        Atom::Lit(Literal::Bytes(_)) => TAG_BYTES,
        Atom::Lit(Literal::VecF32(_)) => TAG_VEC_F32,
        Atom::Lit(Literal::BlobRef { .. }) => TAG_BLOB_REF,
    }
}

/// Encodes an [`Atom`] as `(atom_tag: u8, atom_bytes)`.
pub fn encode_atom(atom: &Atom, out: &mut ByteWriter) -> Result<(), CodecError> {
    match atom {
        Atom::Ref(id) => {
            out.write_u8(TAG_REF);
            out.write_identity(*id);
        }
        Atom::Lit(Literal::Null) => {
            out.write_u8(TAG_NULL);
        }
        Atom::Lit(Literal::Bool(v)) => {
            out.write_u8(TAG_BOOL);
            out.write_u8(u8::from(*v));
        }
        Atom::Lit(Literal::Int64(v)) => {
            out.write_u8(TAG_INT64);
            out.write_i64_le(*v);
        }
        Atom::Lit(Literal::UInt64(v)) => {
            out.write_u8(TAG_UINT64);
            out.write_u64_le(*v);
        }
        Atom::Lit(Literal::Float64(v)) => {
            out.write_u8(TAG_FLOAT64);
            out.write_u64_le(v.to_bits());
        }
        Atom::Lit(Literal::Decimal128(v)) => {
            out.write_u8(TAG_DECIMAL128);
            out.write_i128_le(*v);
        }
        Atom::Lit(Literal::Timestamp(v)) => {
            out.write_u8(TAG_TIMESTAMP);
            out.write_i64_le(*v);
        }
        Atom::Lit(Literal::Utf8(s)) => {
            out.write_u8(TAG_UTF8);
            out.write_uvarint(s.len() as u64);
            out.write_bytes(s.as_bytes());
        }
        Atom::Lit(Literal::Bytes(b)) => {
            out.write_u8(TAG_BYTES);
            out.write_uvarint(b.len() as u64);
            out.write_bytes(b);
        }
        Atom::Lit(Literal::VecF32(vec)) => {
            out.write_u8(TAG_VEC_F32);
            out.write_uvarint(vec.len() as u64);
            for v in vec {
                out.write_u32_le(v.to_bits());
            }
        }
        Atom::Lit(Literal::BlobRef {
            sha256,
            byte_len,
            chunk_size,
        }) => {
            out.write_u8(TAG_BLOB_REF);
            out.write_bytes(sha256);
            out.write_u64_le(*byte_len);
            out.write_u32_le(*chunk_size);
        }
    }
    Ok(())
}

/// Decodes a canonical [`Atom`] from `reader`.
pub fn decode_atom(reader: &mut ByteReader<'_>) -> Result<Atom, CodecError> {
    let tag = reader.read_u8()?;
    match tag {
        TAG_REF => Ok(Atom::Ref(reader.read_identity()?)),
        TAG_NULL => Ok(Atom::Lit(Literal::Null)),
        TAG_BOOL => match reader.read_u8()? {
            0 => Ok(Atom::Lit(Literal::Bool(false))),
            1 => Ok(Atom::Lit(Literal::Bool(true))),
            other => Err(CodecError::InvalidTag {
                context: "bool",
                tag: other,
            }),
        },
        TAG_INT64 => Ok(Atom::Lit(Literal::Int64(reader.read_i64_le()?))),
        TAG_UINT64 => Ok(Atom::Lit(Literal::UInt64(reader.read_u64_le()?))),
        TAG_FLOAT64 => {
            let raw = f64::from_bits(reader.read_u64_le()?);
            let canonical = CanonicalF64::new(raw);
            if canonical.to_bits() != raw.to_bits() {
                return Err(CodecError::InvalidTag {
                    context: "non_canonical_f64",
                    tag: TAG_FLOAT64,
                });
            }
            Ok(Atom::Lit(Literal::Float64(canonical)))
        }
        TAG_DECIMAL128 => Ok(Atom::Lit(Literal::Decimal128(reader.read_i128_le()?))),
        TAG_TIMESTAMP => Ok(Atom::Lit(Literal::Timestamp(reader.read_i64_le()?))),
        TAG_UTF8 => {
            let len =
                usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
            let bytes = reader.read_slice(len)?;
            let s = std::str::from_utf8(bytes)
                .map_err(|_| CodecError::InvalidUtf8)?
                .to_owned();
            Ok(Atom::Lit(Literal::Utf8(s)))
        }
        TAG_BYTES => {
            let len =
                usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
            let bytes = reader.read_slice(len)?.to_vec();
            Ok(Atom::Lit(Literal::Bytes(bytes)))
        }
        TAG_VEC_F32 => {
            let count =
                usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
            reader.checked_capacity(count, 4)?;
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                let raw = f32::from_bits(reader.read_u32_le()?);
                let canonical = CanonicalF32::new(raw);
                if canonical.to_bits() != raw.to_bits() {
                    return Err(CodecError::InvalidTag {
                        context: "non_canonical_f32",
                        tag: TAG_VEC_F32,
                    });
                }
                out.push(canonical);
            }
            Ok(Atom::Lit(Literal::VecF32(out)))
        }
        TAG_BLOB_REF => {
            let sha256 = reader.read_exact::<32>()?;
            let byte_len = reader.read_u64_le()?;
            let chunk_size = reader.read_u32_le()?;
            Ok(Atom::Lit(Literal::BlobRef {
                sha256,
                byte_len,
                chunk_size,
            }))
        }
        other => Err(CodecError::InvalidTag {
            context: "atom",
            tag: other,
        }),
    }
}
