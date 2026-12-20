//! Zero-copy little-endian `ByteReader` and allocating `ByteWriter`.

use axiom_core::{HlcTimestamp, Identity};

use crate::error::CodecError;
use crate::varint::{decode_uvarint, encode_uvarint};

/// Zero-copy cursor over a borrowed byte slice.
#[derive(Debug, Clone)]
pub struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    #[inline]
    pub const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline]
    pub const fn position(&self) -> usize {
        self.pos
    }

    #[inline]
    pub const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    #[inline]
    pub fn remaining_slice(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    pub fn read_slice(&mut self, len: usize) -> Result<&'a [u8], CodecError> {
        let remaining = self.remaining();
        if len > remaining {
            return Err(CodecError::UnexpectedEof {
                needed: len,
                remaining,
            });
        }
        let slice = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    pub fn read_exact<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        let slice = self.read_slice(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    pub fn read_u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.read_exact::<1>()?[0])
    }

    pub fn read_u16_le(&mut self) -> Result<u16, CodecError> {
        Ok(u16::from_le_bytes(self.read_exact::<2>()?))
    }

    pub fn read_u32_le(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.read_exact::<4>()?))
    }

    pub fn read_u64_le(&mut self) -> Result<u64, CodecError> {
        Ok(u64::from_le_bytes(self.read_exact::<8>()?))
    }

    pub fn read_i64_le(&mut self) -> Result<i64, CodecError> {
        Ok(i64::from_le_bytes(self.read_exact::<8>()?))
    }

    pub fn read_i128_le(&mut self) -> Result<i128, CodecError> {
        Ok(i128::from_le_bytes(self.read_exact::<16>()?))
    }

    pub fn read_uvarint(&mut self) -> Result<u64, CodecError> {
        let (value, consumed) = decode_uvarint(self.remaining_slice())?;
        self.pos += consumed;
        Ok(value)
    }

    pub fn read_identity(&mut self) -> Result<Identity, CodecError> {
        Ok(Identity::from_le_bytes(self.read_exact::<16>()?))
    }

    pub fn read_hlc(&mut self) -> Result<HlcTimestamp, CodecError> {
        Ok(HlcTimestamp::from_le_bytes(self.read_exact::<16>()?))
    }

    /// Verifies no trailing bytes remain in the reader.
    pub fn finish_exact(&self) -> Result<(), CodecError> {
        let rem = self.remaining();
        if rem == 0 {
            Ok(())
        } else {
            Err(CodecError::TrailingBytes(rem))
        }
    }

    /// Validates that `count` elements of at least `min_elem_bytes` fit in `remaining()`.
    /// Protects `Vec::with_capacity` against OOM aborts on crafted lengths/counts.
    pub fn checked_capacity(
        &self,
        count: usize,
        min_elem_bytes: usize,
    ) -> Result<usize, CodecError> {
        let needed = count
            .checked_mul(min_elem_bytes)
            .ok_or(CodecError::LengthOverflow)?;
        let remaining = self.remaining();
        if needed > remaining {
            return Err(CodecError::UnexpectedEof { needed, remaining });
        }
        Ok(count)
    }
}

/// Validates that `count` elements of at least `min_elem_bytes` fit within `remaining`.
pub fn checked_vec_capacity(
    count: usize,
    min_elem_bytes: usize,
    remaining: usize,
) -> Result<usize, CodecError> {
    let needed = count
        .checked_mul(min_elem_bytes)
        .ok_or(CodecError::LengthOverflow)?;
    if needed > remaining {
        return Err(CodecError::UnexpectedEof { needed, remaining });
    }
    Ok(count)
}

/// Canonical little-endian byte writer.
#[derive(Debug, Clone, Default)]
pub struct ByteWriter {
    buf: Vec<u8>,
}

impl ByteWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    #[inline]
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub fn write_u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    pub fn write_u16_le(&mut self, value: u16) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_u32_le(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_u64_le(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_i64_le(&mut self, value: i64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_i128_le(&mut self, value: i128) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub fn write_uvarint(&mut self, value: u64) {
        encode_uvarint(value, &mut self.buf);
    }

    pub fn write_identity(&mut self, id: Identity) {
        self.buf.extend_from_slice(&id.to_le_bytes());
    }

    pub fn write_hlc(&mut self, hlc: HlcTimestamp) {
        self.buf.extend_from_slice(&hlc.to_le_bytes());
    }
}
