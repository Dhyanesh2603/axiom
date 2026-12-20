//! Emergent-Shape Archetype columnar compression for `.axseg` v2 segments.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, CanonicalF32, CanonicalF64, HlcTimestamp, Identity,
    KindId, Literal, RoleId, ValidInterval,
};

use crate::atom::{
    TAG_BLOB_REF, TAG_BOOL, TAG_BYTES, TAG_DECIMAL128, TAG_FLOAT64, TAG_INT64, TAG_NULL, TAG_REF,
    TAG_TIMESTAMP, TAG_UINT64, TAG_UTF8, TAG_VEC_F32, atom_tag,
};
use crate::crc32c::crc32c;
use crate::cursor::{ByteReader, ByteWriter};
use crate::error::CodecError;
use crate::symbol::{SymbolId, SymbolTable};

/// Minimum number of assertions sharing a shape to trigger columnar Archetype packing.
pub const ARCHETYPE_MIN_GROUP_SIZE: usize = 4;

/// Structural shape signature discovered dynamically without upfront table schemas.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArchetypeSignature {
    pub kind_sym: u32,
    pub role_syms: Vec<u32>,
    pub atom_tags: Vec<u8>,
}

/// Computes the canonical [`ArchetypeSignature`] for `assertion`, interning symbols as needed.
pub fn archetype_signature_of(
    assertion: &Assertion,
    symbols: &mut SymbolTable,
) -> ArchetypeSignature {
    let kind_sym = symbols.intern(assertion.kind.as_identity(), None).0;
    let mut pairs: Vec<(u32, u8)> = assertion
        .bindings
        .iter()
        .map(|(role, atom)| (symbols.intern(role.as_identity(), None).0, atom_tag(atom)))
        .collect();
    pairs.sort_by_key(|(sym, _)| *sym);

    let role_syms = pairs.iter().map(|(s, _)| *s).collect();
    let atom_tags = pairs.iter().map(|(_, t)| *t).collect();
    ArchetypeSignature {
        kind_sym,
        role_syms,
        atom_tags,
    }
}

#[inline]
const fn zigzag_encode_i64(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

#[inline]
const fn zigzag_decode_i64(value: u64) -> i64 {
    ((value >> 1) as i64) ^ (-((value & 1) as i64))
}

fn pack_bits(flags: &[bool], out: &mut ByteWriter) {
    let byte_len = flags.len().div_ceil(8);
    let mut buf = vec![0u8; byte_len];
    for (i, &flag) in flags.iter().enumerate() {
        if flag {
            buf[i / 8] |= 1 << (i % 8);
        }
    }
    out.write_bytes(&buf);
}

fn unpack_bits(reader: &mut ByteReader<'_>, count: usize) -> Result<Vec<bool>, CodecError> {
    let byte_len = count.div_ceil(8);
    let raw = reader.read_slice(byte_len)?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push((raw[i / 8] & (1 << (i % 8))) != 0);
    }
    Ok(out)
}

fn encode_identity_column(values: &[Identity], out: &mut ByteWriter) {
    let mut unique: Vec<Identity> = Vec::new();
    let mut index: HashMap<Identity, u64> = HashMap::new();
    let mut indices = Vec::with_capacity(values.len());
    for &id in values {
        let next = unique.len() as u64;
        let idx = *index.entry(id).or_insert_with(|| {
            unique.push(id);
            next
        });
        indices.push(idx);
    }

    // Mode 1 = dictionary when it saves space, else Mode 0 = raw fixed-width.
    if unique.len() * 16 + indices.len() * 2 < values.len() * 16 {
        out.write_u8(1);
        out.write_uvarint(unique.len() as u64);
        for id in unique {
            out.write_identity(id);
        }
        for idx in indices {
            out.write_uvarint(idx);
        }
    } else {
        out.write_u8(0);
        for &id in values {
            out.write_identity(id);
        }
    }
}

fn decode_identity_column(
    reader: &mut ByteReader<'_>,
    count: usize,
) -> Result<Vec<Identity>, CodecError> {
    match reader.read_u8()? {
        0 => {
            reader.checked_capacity(count, 16)?;
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                out.push(reader.read_identity()?);
            }
            Ok(out)
        }
        1 => {
            let dict_len =
                usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
            reader.checked_capacity(dict_len, 16)?;
            let mut dict = Vec::with_capacity(dict_len);
            for _ in 0..dict_len {
                dict.push(reader.read_identity()?);
            }
            reader.checked_capacity(count, 1)?;
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                let idx = usize::try_from(reader.read_uvarint()?)
                    .map_err(|_| CodecError::LengthOverflow)?;
                let id = *dict.get(idx).ok_or(CodecError::LengthOverflow)?;
                out.push(id);
            }
            Ok(out)
        }
        other => Err(CodecError::InvalidTag {
            context: "identity_col_mode",
            tag: other,
        }),
    }
}

fn encode_u32_dict_column(values: &[u32], out: &mut ByteWriter) {
    let mut dict: Vec<u32> = Vec::new();
    let mut map: HashMap<u32, u64> = HashMap::new();
    let mut indices = Vec::with_capacity(values.len());
    for &v in values {
        let next = dict.len() as u64;
        let idx = *map.entry(v).or_insert_with(|| {
            dict.push(v);
            next
        });
        indices.push(idx);
    }
    out.write_uvarint(dict.len() as u64);
    for v in dict {
        out.write_u32_le(v);
    }
    for idx in indices {
        out.write_uvarint(idx);
    }
}

fn decode_u32_dict_column(
    reader: &mut ByteReader<'_>,
    count: usize,
) -> Result<Vec<u32>, CodecError> {
    let dict_len =
        usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
    reader.checked_capacity(dict_len, 4)?;
    let mut dict = Vec::with_capacity(dict_len);
    for _ in 0..dict_len {
        dict.push(reader.read_u32_le()?);
    }
    reader.checked_capacity(count, 1)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let idx =
            usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        out.push(*dict.get(idx).ok_or(CodecError::LengthOverflow)?);
    }
    Ok(out)
}

fn encode_utf8_column(values: &[&str], out: &mut ByteWriter) {
    let mut dict: Vec<&str> = Vec::new();
    let mut map: HashMap<&str, u64> = HashMap::new();
    let mut indices = Vec::with_capacity(values.len());
    for &s in values {
        let next = dict.len() as u64;
        let idx = *map.entry(s).or_insert_with(|| {
            dict.push(s);
            next
        });
        indices.push(idx);
    }

    if dict.len() * 4 <= values.len() * 3 {
        out.write_u8(1);
        out.write_uvarint(dict.len() as u64);
        for s in dict {
            out.write_uvarint(s.len() as u64);
            out.write_bytes(s.as_bytes());
        }
        for idx in indices {
            out.write_uvarint(idx);
        }
    } else {
        out.write_u8(0);
        for &s in values {
            out.write_uvarint(s.len() as u64);
            out.write_bytes(s.as_bytes());
        }
    }
}

const MAX_ARCHETYPE_CELLS: usize = 4_000_000;
const MAX_ARCHETYPE_DECODED_BYTES: usize = 64 * 1024 * 1024;

fn decode_utf8_column(
    reader: &mut ByteReader<'_>,
    count: usize,
) -> Result<Vec<String>, CodecError> {
    match reader.read_u8()? {
        0 => {
            reader.checked_capacity(count, 1)?;
            let mut out = Vec::with_capacity(count);
            let mut decoded_bytes = 0usize;
            for _ in 0..count {
                let len = usize::try_from(reader.read_uvarint()?)
                    .map_err(|_| CodecError::LengthOverflow)?;
                let bytes = reader.read_slice(len)?;
                decoded_bytes = decoded_bytes
                    .checked_add(len)
                    .ok_or(CodecError::LengthOverflow)?;
                if decoded_bytes > MAX_ARCHETYPE_DECODED_BYTES {
                    return Err(CodecError::LengthOverflow);
                }
                let s = std::str::from_utf8(bytes)
                    .map_err(|_| CodecError::InvalidUtf8)?
                    .to_owned();
                out.push(s);
            }
            Ok(out)
        }
        1 => {
            let dict_len =
                usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
            reader.checked_capacity(dict_len, 1)?;
            let mut dict = Vec::with_capacity(dict_len);
            for _ in 0..dict_len {
                let len = usize::try_from(reader.read_uvarint()?)
                    .map_err(|_| CodecError::LengthOverflow)?;
                let bytes = reader.read_slice(len)?;
                let s = std::str::from_utf8(bytes)
                    .map_err(|_| CodecError::InvalidUtf8)?
                    .to_owned();
                dict.push(s);
            }
            reader.checked_capacity(count, 1)?;
            let mut out = Vec::with_capacity(count);
            let mut decoded_bytes = 0usize;
            for _ in 0..count {
                let idx = usize::try_from(reader.read_uvarint()?)
                    .map_err(|_| CodecError::LengthOverflow)?;
                let entry = dict.get(idx).ok_or(CodecError::LengthOverflow)?;
                decoded_bytes = decoded_bytes
                    .checked_add(entry.len())
                    .ok_or(CodecError::LengthOverflow)?;
                if decoded_bytes > MAX_ARCHETYPE_DECODED_BYTES {
                    return Err(CodecError::LengthOverflow);
                }
                out.push(entry.clone());
            }
            Ok(out)
        }
        other => Err(CodecError::InvalidTag {
            context: "utf8_col_mode",
            tag: other,
        }),
    }
}

fn encode_sparse_edges(lists: &[&BTreeSet<AssertionId>], out: &mut ByteWriter) {
    let present: Vec<(usize, &BTreeSet<AssertionId>)> = lists
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.is_empty())
        .map(|(i, s)| (i, *s))
        .collect();
    out.write_uvarint(present.len() as u64);
    for (row_idx, set) in present {
        out.write_uvarint(row_idx as u64);
        out.write_uvarint(set.len() as u64);
        for aid in set {
            out.write_identity(aid.as_identity());
        }
    }
}

fn decode_sparse_edges(
    reader: &mut ByteReader<'_>,
    count: usize,
) -> Result<Vec<BTreeSet<AssertionId>>, CodecError> {
    let mut out = vec![BTreeSet::new(); count];
    let present_count =
        usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
    let mut prev_row: Option<usize> = None;
    for _ in 0..present_count {
        let row_idx =
            usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        if row_idx >= count {
            return Err(CodecError::LengthOverflow);
        }
        if let Some(p_row) = prev_row
            && row_idx <= p_row
        {
            return Err(CodecError::NonCanonicalOrder {
                context: "archetype_sparse_edges",
            });
        }
        prev_row = Some(row_idx);
        let edge_len =
            usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        let mut prev: Option<AssertionId> = None;
        for _ in 0..edge_len {
            let aid = AssertionId::from_identity(reader.read_identity()?);
            if let Some(p) = prev
                && aid <= p
            {
                return Err(CodecError::NonCanonicalOrder {
                    context: "archetype_sparse_edges",
                });
            }
            prev = Some(aid);
            out[row_idx].insert(aid);
        }
    }
    Ok(out)
}

/// Encodes a homogeneous group of assertions sharing `sig` into a CRC32C-checksummed
/// columnar `ArchetypeBlock`.
pub fn encode_archetype_block(
    sig: &ArchetypeSignature,
    assertions: &[Assertion],
    symbols: &mut SymbolTable,
) -> Result<Vec<u8>, CodecError> {
    if assertions.is_empty() {
        return Err(CodecError::LengthOverflow);
    }

    let count = assertions.len();
    let count_u32 = u32::try_from(count).map_err(|_| CodecError::LengthOverflow)?;

    let mut body = ByteWriter::new();
    body.write_u32_le(count_u32);
    body.write_u32_le(sig.kind_sym);
    body.write_uvarint(sig.role_syms.len() as u64);
    for (&r_sym, &tag) in sig.role_syms.iter().zip(sig.atom_tags.iter()) {
        body.write_u32_le(r_sym);
        body.write_u8(tag);
    }

    let base_phys = assertions
        .iter()
        .map(|a| a.t_assert.physical_ms)
        .min()
        .expect("non-empty");
    let base_v_start = assertions
        .iter()
        .map(|a| a.t_valid.start())
        .min()
        .expect("non-empty");
    body.write_u64_le(base_phys);
    body.write_i64_le(base_v_start);

    // Bit-packed op & unbounded v_end flags.
    let op_bits: Vec<bool> = assertions
        .iter()
        .map(|a| a.op == AssertionOp::Retract)
        .collect();
    let unbounded_bits: Vec<bool> = assertions
        .iter()
        .map(|a| a.t_valid.end() == ValidInterval::UNBOUNDED_END)
        .collect();
    pack_bits(&op_bits, &mut body);
    pack_bits(&unbounded_bits, &mut body);

    // Assertion IDs.
    for a in assertions {
        a.validate_local()?;
        body.write_identity(a.aid.as_identity());
    }

    // Dictionary-encoded provenance column.
    let provs: Vec<Identity> = assertions.iter().map(|a| a.provenance).collect();
    encode_identity_column(&provs, &mut body);

    // HLC delta columns.
    for a in assertions {
        body.write_uvarint(a.t_assert.physical_ms - base_phys);
    }
    for a in assertions {
        body.write_uvarint(u64::from(a.t_assert.logical));
    }
    let nodes: Vec<u32> = assertions.iter().map(|a| a.t_assert.node_id).collect();
    encode_u32_dict_column(&nodes, &mut body);

    // Valid-time delta columns.
    for a in assertions {
        body.write_uvarint(zigzag_encode_i64(
            a.t_valid.start().wrapping_sub(base_v_start),
        ));
    }
    for (a, &is_unbounded) in assertions.iter().zip(unbounded_bits.iter()) {
        if !is_unbounded {
            body.write_uvarint(zigzag_encode_i64(
                a.t_valid.end().wrapping_sub(a.t_valid.start()),
            ));
        }
    }

    // Resolve RoleIds corresponding to `sig.role_syms`.
    let role_ids: Vec<RoleId> = sig
        .role_syms
        .iter()
        .map(|&s| symbols.resolve(SymbolId(s)).map(RoleId::from_identity))
        .collect::<Result<Vec<_>, _>>()?;

    // Columnar binding values.
    for (&role_id, &tag) in role_ids.iter().zip(sig.atom_tags.iter()) {
        match tag {
            TAG_REF => {
                let refs: Vec<Identity> = assertions
                    .iter()
                    .map(|a| match a.bindings.get(&role_id) {
                        Some(Atom::Ref(id)) => Ok(*id),
                        _ => Err(CodecError::InvalidTag {
                            context: "archetype_ref_col",
                            tag,
                        }),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                encode_identity_column(&refs, &mut body);
            }
            TAG_NULL => {} // 0 bytes!
            TAG_BOOL => {
                let bools: Vec<bool> = assertions
                    .iter()
                    .map(|a| match a.bindings.get(&role_id) {
                        Some(Atom::Lit(Literal::Bool(v))) => Ok(*v),
                        _ => Err(CodecError::InvalidTag {
                            context: "archetype_bool_col",
                            tag,
                        }),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                pack_bits(&bools, &mut body);
            }
            TAG_INT64 | TAG_TIMESTAMP => {
                let ints: Vec<i64> = assertions
                    .iter()
                    .map(|a| match (tag, a.bindings.get(&role_id)) {
                        (TAG_INT64, Some(Atom::Lit(Literal::Int64(v))))
                        | (TAG_TIMESTAMP, Some(Atom::Lit(Literal::Timestamp(v)))) => Ok(*v),
                        _ => Err(CodecError::InvalidTag {
                            context: "archetype_i64_col",
                            tag,
                        }),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let base = *ints.iter().min().expect("non-empty");
                body.write_i64_le(base);
                for v in ints {
                    body.write_uvarint(zigzag_encode_i64(v.wrapping_sub(base)));
                }
            }
            TAG_UINT64 => {
                let uints: Vec<u64> = assertions
                    .iter()
                    .map(|a| match a.bindings.get(&role_id) {
                        Some(Atom::Lit(Literal::UInt64(v))) => Ok(*v),
                        _ => Err(CodecError::InvalidTag {
                            context: "archetype_u64_col",
                            tag,
                        }),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let base = *uints.iter().min().expect("non-empty");
                body.write_u64_le(base);
                for v in uints {
                    body.write_uvarint(v.wrapping_sub(base));
                }
            }
            TAG_FLOAT64 => {
                for a in assertions {
                    match a.bindings.get(&role_id) {
                        Some(Atom::Lit(Literal::Float64(v))) => body.write_u64_le(v.to_bits()),
                        _ => {
                            return Err(CodecError::InvalidTag {
                                context: "archetype_f64_col",
                                tag,
                            });
                        }
                    }
                }
            }
            TAG_DECIMAL128 => {
                for a in assertions {
                    match a.bindings.get(&role_id) {
                        Some(Atom::Lit(Literal::Decimal128(v))) => body.write_i128_le(*v),
                        _ => {
                            return Err(CodecError::InvalidTag {
                                context: "archetype_dec128_col",
                                tag,
                            });
                        }
                    }
                }
            }
            TAG_UTF8 => {
                let strs: Vec<&str> = assertions
                    .iter()
                    .map(|a| match a.bindings.get(&role_id) {
                        Some(Atom::Lit(Literal::Utf8(s))) => Ok(s.as_str()),
                        _ => Err(CodecError::InvalidTag {
                            context: "archetype_utf8_col",
                            tag,
                        }),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                encode_utf8_column(&strs, &mut body);
            }
            TAG_BYTES => {
                for a in assertions {
                    match a.bindings.get(&role_id) {
                        Some(Atom::Lit(Literal::Bytes(b))) => {
                            body.write_uvarint(b.len() as u64);
                            body.write_bytes(b);
                        }
                        _ => {
                            return Err(CodecError::InvalidTag {
                                context: "archetype_bytes_col",
                                tag,
                            });
                        }
                    }
                }
            }
            TAG_VEC_F32 => {
                for a in assertions {
                    match a.bindings.get(&role_id) {
                        Some(Atom::Lit(Literal::VecF32(vec))) => {
                            body.write_uvarint(vec.len() as u64);
                            for v in vec {
                                body.write_u32_le(v.to_bits());
                            }
                        }
                        _ => {
                            return Err(CodecError::InvalidTag {
                                context: "archetype_vec_f32_col",
                                tag,
                            });
                        }
                    }
                }
            }
            TAG_BLOB_REF => {
                for a in assertions {
                    match a.bindings.get(&role_id) {
                        Some(Atom::Lit(Literal::BlobRef {
                            sha256,
                            byte_len,
                            chunk_size,
                        })) => {
                            body.write_bytes(sha256);
                            body.write_u64_le(*byte_len);
                            body.write_u32_le(*chunk_size);
                        }
                        _ => {
                            return Err(CodecError::InvalidTag {
                                context: "archetype_blob_ref_col",
                                tag,
                            });
                        }
                    }
                }
            }
            other => {
                return Err(CodecError::InvalidTag {
                    context: "archetype_atom_tag",
                    tag: other,
                });
            }
        }
    }

    // Sparse causal edge columns.
    let sups: Vec<&BTreeSet<AssertionId>> = assertions.iter().map(|a| &a.supersedes).collect();
    let causes: Vec<&BTreeSet<AssertionId>> = assertions.iter().map(|a| &a.causes).collect();
    encode_sparse_edges(&sups, &mut body);
    encode_sparse_edges(&causes, &mut body);

    let body_bytes = body.into_bytes();
    let body_len = u32::try_from(body_bytes.len()).map_err(|_| CodecError::LengthOverflow)?;
    let crc = crc32c(&body_bytes);

    let mut out = ByteWriter::with_capacity(8 + body_bytes.len());
    out.write_u32_le(body_len);
    out.write_bytes(&body_bytes);
    out.write_u32_le(crc);
    Ok(out.into_bytes())
}

/// Decodes and CRC32C-verifies a columnar `ArchetypeBlock`, returning `(assertions, bytes_consumed)`.
pub fn decode_archetype_block(
    input: &[u8],
    symbols: &SymbolTable,
) -> Result<(Vec<Assertion>, usize), CodecError> {
    let mut reader = ByteReader::new(input);
    let body_len = reader.read_u32_le()? as usize;
    let body_bytes = reader.read_slice(body_len)?;
    let stored_crc = reader.read_u32_le()?;
    let computed = crc32c(body_bytes);
    if stored_crc != computed {
        return Err(CodecError::ChecksumMismatch {
            expected: computed,
            found: stored_crc,
        });
    }

    let mut body = ByteReader::new(body_bytes);
    let count = body.read_u32_le()? as usize;
    if count == 0 {
        return Err(CodecError::LengthOverflow);
    }
    body.checked_capacity(count, 16)?;
    let kind_sym = SymbolId(body.read_u32_le()?);
    let kind = KindId::from_identity(symbols.resolve(kind_sym)?);
    let role_count =
        usize::try_from(body.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
    body.checked_capacity(role_count, 5)?;
    let total_cells = role_count
        .checked_mul(count)
        .ok_or(CodecError::LengthOverflow)?;
    if total_cells > MAX_ARCHETYPE_CELLS {
        return Err(CodecError::LengthOverflow);
    }
    let mut roles = Vec::with_capacity(role_count);
    let mut tags = Vec::with_capacity(role_count);
    let mut prev_sym: Option<u32> = None;
    for _ in 0..role_count {
        let sym_raw = body.read_u32_le()?;
        if let Some(prev) = prev_sym
            && sym_raw <= prev
        {
            return Err(CodecError::NonCanonicalOrder {
                context: "archetype_roles",
            });
        }
        prev_sym = Some(sym_raw);
        let role = RoleId::from_identity(symbols.resolve(SymbolId(sym_raw))?);
        let tag = body.read_u8()?;
        roles.push(role);
        tags.push(tag);
    }

    let base_phys = body.read_u64_le()?;
    let base_v_start = body.read_i64_le()?;
    let op_bits = unpack_bits(&mut body, count)?;
    let unbounded_bits = unpack_bits(&mut body, count)?;

    let mut aids = Vec::with_capacity(count);
    for _ in 0..count {
        aids.push(AssertionId::from_identity(body.read_identity()?));
    }

    let provs = decode_identity_column(&mut body, count)?;

    let mut phys_ms = Vec::with_capacity(count);
    for _ in 0..count {
        phys_ms.push(base_phys.wrapping_add(body.read_uvarint()?));
    }
    let mut logicals = Vec::with_capacity(count);
    for _ in 0..count {
        let l = u32::try_from(body.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        logicals.push(l);
    }
    let nodes = decode_u32_dict_column(&mut body, count)?;

    let mut v_starts = Vec::with_capacity(count);
    for _ in 0..count {
        let delta = zigzag_decode_i64(body.read_uvarint()?);
        v_starts.push(base_v_start.wrapping_add(delta));
    }
    let mut t_valids = Vec::with_capacity(count);
    for i in 0..count {
        let end = if unbounded_bits[i] {
            ValidInterval::UNBOUNDED_END
        } else {
            let delta = zigzag_decode_i64(body.read_uvarint()?);
            v_starts[i].wrapping_add(delta)
        };
        t_valids.push(ValidInterval::new(v_starts[i], end)?);
    }

    // Decode binding columns.
    let mut binding_cols: Vec<Vec<Atom>> = Vec::with_capacity(role_count);
    for &tag in &tags {
        let col = match tag {
            TAG_REF => decode_identity_column(&mut body, count)?
                .into_iter()
                .map(Atom::Ref)
                .collect(),
            TAG_NULL => vec![Atom::Lit(Literal::Null); count],
            TAG_BOOL => unpack_bits(&mut body, count)?
                .into_iter()
                .map(Atom::bool)
                .collect(),
            TAG_INT64 | TAG_TIMESTAMP => {
                let base = body.read_i64_le()?;
                let mut col = Vec::with_capacity(count);
                for _ in 0..count {
                    let v = base.wrapping_add(zigzag_decode_i64(body.read_uvarint()?));
                    col.push(if tag == TAG_INT64 {
                        Atom::int64(v)
                    } else {
                        Atom::timestamp(v)
                    });
                }
                col
            }
            TAG_UINT64 => {
                let base = body.read_u64_le()?;
                let mut col = Vec::with_capacity(count);
                for _ in 0..count {
                    col.push(Atom::uint64(base.wrapping_add(body.read_uvarint()?)));
                }
                col
            }
            TAG_FLOAT64 => {
                let mut col = Vec::with_capacity(count);
                for _ in 0..count {
                    let raw = f64::from_bits(body.read_u64_le()?);
                    let canonical = CanonicalF64::new(raw);
                    if canonical.to_bits() != raw.to_bits() {
                        return Err(CodecError::InvalidTag {
                            context: "non_canonical_f64",
                            tag,
                        });
                    }
                    col.push(Atom::Lit(Literal::Float64(canonical)));
                }
                col
            }
            TAG_DECIMAL128 => {
                let mut col = Vec::with_capacity(count);
                for _ in 0..count {
                    col.push(Atom::decimal128(body.read_i128_le()?));
                }
                col
            }
            TAG_UTF8 => decode_utf8_column(&mut body, count)?
                .into_iter()
                .map(Atom::utf8)
                .collect(),
            TAG_BYTES => {
                let mut col = Vec::with_capacity(count);
                let mut decoded_bytes = 0usize;
                for _ in 0..count {
                    let len = usize::try_from(body.read_uvarint()?)
                        .map_err(|_| CodecError::LengthOverflow)?;
                    decoded_bytes = decoded_bytes
                        .checked_add(len)
                        .ok_or(CodecError::LengthOverflow)?;
                    if decoded_bytes > MAX_ARCHETYPE_DECODED_BYTES {
                        return Err(CodecError::LengthOverflow);
                    }
                    col.push(Atom::bytes(body.read_slice(len)?.to_vec()));
                }
                col
            }
            TAG_VEC_F32 => {
                let mut col = Vec::with_capacity(count);
                let mut decoded_bytes = 0usize;
                for _ in 0..count {
                    let len = usize::try_from(body.read_uvarint()?)
                        .map_err(|_| CodecError::LengthOverflow)?;
                    let byte_len = len.checked_mul(4).ok_or(CodecError::LengthOverflow)?;
                    decoded_bytes = decoded_bytes
                        .checked_add(byte_len)
                        .ok_or(CodecError::LengthOverflow)?;
                    if decoded_bytes > MAX_ARCHETYPE_DECODED_BYTES {
                        return Err(CodecError::LengthOverflow);
                    }
                    body.checked_capacity(len, 4)?;
                    let mut vec = Vec::with_capacity(len);
                    for _ in 0..len {
                        let raw = f32::from_bits(body.read_u32_le()?);
                        let canonical = CanonicalF32::new(raw);
                        if canonical.to_bits() != raw.to_bits() {
                            return Err(CodecError::InvalidTag {
                                context: "non_canonical_f32",
                                tag,
                            });
                        }
                        vec.push(canonical);
                    }
                    col.push(Atom::Lit(Literal::VecF32(vec)));
                }
                col
            }
            TAG_BLOB_REF => {
                let mut col = Vec::with_capacity(count);
                for _ in 0..count {
                    let sha256 = body.read_exact::<32>()?;
                    let byte_len = body.read_u64_le()?;
                    let chunk_size = body.read_u32_le()?;
                    col.push(Atom::blob_ref(sha256, byte_len, chunk_size));
                }
                col
            }
            other => {
                return Err(CodecError::InvalidTag {
                    context: "archetype_atom_tag",
                    tag: other,
                });
            }
        };
        binding_cols.push(col);
    }

    let sups = decode_sparse_edges(&mut body, count)?;
    let causes = decode_sparse_edges(&mut body, count)?;
    body.finish_exact()?;

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let mut bindings = BTreeMap::new();
        for (col_idx, &role) in roles.iter().enumerate() {
            bindings.insert(role, binding_cols[col_idx][i].clone());
        }
        let assertion = Assertion {
            aid: aids[i],
            kind,
            op: if op_bits[i] {
                AssertionOp::Retract
            } else {
                AssertionOp::Assert
            },
            bindings,
            supersedes: sups[i].clone(),
            causes: causes[i].clone(),
            t_valid: t_valids[i],
            t_assert: HlcTimestamp::new(phys_ms[i], logicals[i], nodes[i]),
            provenance: provs[i],
        };
        assertion.validate_local()?;
        out.push(assertion);
    }

    Ok((out, reader.position()))
}
