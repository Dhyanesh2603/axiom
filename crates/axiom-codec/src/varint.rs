//! Canonical unsigned LEB128 varint encoding rejecting overflow and non-minimal forms.

use crate::error::CodecError;

/// Maximum encoded byte length of a `u64` in LEB128.
pub const MAX_UVARINT_LEN: usize = 10;

/// Appends the canonical minimal LEB128 encoding of `value` to `out`.
pub fn encode_uvarint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

/// Decodes a canonical minimal LEB128 `u64` from the front of `input`,
/// returning `(value, bytes_consumed)`.
///
/// Rejects truncated sequences, encodings longer than 10 bytes, `u64` overflow,
/// and non-minimal encodings with a redundant trailing zero byte.
pub fn decode_uvarint(input: &[u8]) -> Result<(u64, usize), CodecError> {
    let mut value: u64 = 0;
    let mut shift: u32 = 0;

    for (idx, &byte) in input.iter().enumerate() {
        if idx >= MAX_UVARINT_LEN {
            return Err(CodecError::InvalidVarint);
        }
        let payload = u64::from(byte & 0x7f);
        if idx == MAX_UVARINT_LEN - 1 && payload > 1 {
            // 10th byte may only carry bit 63 (0 or 1).
            return Err(CodecError::InvalidVarint);
        }
        if idx > 0 && byte == 0 {
            // Redundant trailing 0x00 byte => non-minimal encoding.
            return Err(CodecError::InvalidVarint);
        }
        value |= payload << shift;
        if byte & 0x80 == 0 {
            return Ok((value, idx + 1));
        }
        shift += 7;
    }

    Err(CodecError::UnexpectedEof {
        needed: 1,
        remaining: 0,
    })
}
