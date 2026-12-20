//! Canonical encoding for individual [`Assertion`]s and checksummed `AssertionBlock`s.

use std::collections::{BTreeMap, BTreeSet};

use axiom_core::{Assertion, AssertionId, AssertionOp, KindId, RoleId, ValidInterval};

use crate::atom::{decode_atom, encode_atom};
use crate::crc32c::crc32c;
use crate::cursor::{ByteReader, ByteWriter};
use crate::error::CodecError;
use crate::symbol::{SymbolId, SymbolTable};

/// Encodes an [`Assertion`] using interned `SymbolId`s from `symbols`.
///
/// Bindings are canonically ordered strictly ascending by `role_sym`.
/// `supersedes` and `causes` are canonically ordered strictly ascending by `AssertionId`.
pub fn encode_assertion(
    assertion: &Assertion,
    symbols: &mut SymbolTable,
    out: &mut ByteWriter,
) -> Result<(), CodecError> {
    assertion.validate_local()?;

    out.write_identity(assertion.aid.as_identity());
    let kind_sym = symbols.intern(assertion.kind.as_identity(), None);
    out.write_u32_le(kind_sym.0);
    out.write_u8(match assertion.op {
        AssertionOp::Assert => 0,
        AssertionOp::Retract => 1,
    });

    // Intern all roles and sort strictly ascending by interned SymbolId.
    let mut sorted_bindings: Vec<(SymbolId, &axiom_core::Atom)> = assertion
        .bindings
        .iter()
        .map(|(role, atom)| (symbols.intern(role.as_identity(), None), atom))
        .collect();
    sorted_bindings.sort_by_key(|(sym, _)| *sym);

    out.write_uvarint(sorted_bindings.len() as u64);
    for (role_sym, atom) in sorted_bindings {
        out.write_u32_le(role_sym.0);
        encode_atom(atom, out)?;
    }

    // BTreeSet iteration is already strictly ascending by AssertionId.
    out.write_uvarint(assertion.supersedes.len() as u64);
    for sup in &assertion.supersedes {
        out.write_identity(sup.as_identity());
    }

    out.write_uvarint(assertion.causes.len() as u64);
    for cause in &assertion.causes {
        out.write_identity(cause.as_identity());
    }

    out.write_i64_le(assertion.t_valid.start());
    out.write_i64_le(assertion.t_valid.end());
    out.write_hlc(assertion.t_assert);
    out.write_identity(assertion.provenance);
    Ok(())
}

/// Decodes a single canonical [`Assertion`] from `reader`, resolving symbols via `symbols`.
pub fn decode_assertion(
    reader: &mut ByteReader<'_>,
    symbols: &SymbolTable,
) -> Result<Assertion, CodecError> {
    let aid = AssertionId::from_identity(reader.read_identity()?);
    let kind_sym = SymbolId(reader.read_u32_le()?);
    let kind = KindId::from_identity(symbols.resolve(kind_sym)?);
    let op = match reader.read_u8()? {
        0 => AssertionOp::Assert,
        1 => AssertionOp::Retract,
        other => {
            return Err(CodecError::InvalidTag {
                context: "assertion_op",
                tag: other,
            });
        }
    };

    let binding_count =
        usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
    let mut bindings = BTreeMap::new();
    let mut prev_sym: Option<SymbolId> = None;
    for _ in 0..binding_count {
        let role_sym = SymbolId(reader.read_u32_le()?);
        if let Some(prev) = prev_sym
            && role_sym <= prev
        {
            return Err(CodecError::NonCanonicalOrder {
                context: "bindings",
            });
        }
        prev_sym = Some(role_sym);
        let role = RoleId::from_identity(symbols.resolve(role_sym)?);
        let atom = decode_atom(reader)?;
        bindings.insert(role, atom);
    }

    let sup_count =
        usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
    let mut supersedes = BTreeSet::new();
    let mut prev_sup: Option<AssertionId> = None;
    for _ in 0..sup_count {
        let sup = AssertionId::from_identity(reader.read_identity()?);
        if let Some(prev) = prev_sup
            && sup <= prev
        {
            return Err(CodecError::NonCanonicalOrder {
                context: "supersedes",
            });
        }
        prev_sup = Some(sup);
        supersedes.insert(sup);
    }

    let cause_count =
        usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
    let mut causes = BTreeSet::new();
    let mut prev_cause: Option<AssertionId> = None;
    for _ in 0..cause_count {
        let cause = AssertionId::from_identity(reader.read_identity()?);
        if let Some(prev) = prev_cause
            && cause <= prev
        {
            return Err(CodecError::NonCanonicalOrder { context: "causes" });
        }
        prev_cause = Some(cause);
        causes.insert(cause);
    }

    let v_start = reader.read_i64_le()?;
    let v_end = reader.read_i64_le()?;
    let t_valid = ValidInterval::new(v_start, v_end)?;
    let t_assert = reader.read_hlc()?;
    let provenance = reader.read_identity()?;

    let assertion = Assertion {
        aid,
        kind,
        op,
        bindings,
        supersedes,
        causes,
        t_valid,
        t_assert,
        provenance,
    };
    assertion.validate_local()?;
    Ok(assertion)
}

/// Encodes a slice of assertions into a CRC32C-checksummed `AssertionBlock`:
/// `block_len: u32 | entry_count: u32 | entries* | block_crc32c: u32`.
pub fn encode_assertion_block(
    assertions: &[Assertion],
    symbols: &mut SymbolTable,
) -> Result<Vec<u8>, CodecError> {
    let mut body = ByteWriter::new();
    let count = u32::try_from(assertions.len()).map_err(|_| CodecError::LengthOverflow)?;
    body.write_u32_le(count);
    for assertion in assertions {
        encode_assertion(assertion, symbols, &mut body)?;
    }

    let body_bytes = body.into_bytes();
    let body_len = u32::try_from(body_bytes.len()).map_err(|_| CodecError::LengthOverflow)?;
    let crc = crc32c(&body_bytes);

    let mut out = ByteWriter::with_capacity(8 + body_bytes.len());
    out.write_u32_le(body_len);
    out.write_bytes(&body_bytes);
    out.write_u32_le(crc);
    Ok(out.into_bytes())
}

/// Decodes and CRC32C-verifies an `AssertionBlock`, returning `(assertions, bytes_consumed)`.
pub fn decode_assertion_block(
    input: &[u8],
    symbols: &SymbolTable,
) -> Result<(Vec<Assertion>, usize), CodecError> {
    let mut reader = ByteReader::new(input);
    let body_len = reader.read_u32_le()? as usize;
    let body_bytes = reader.read_slice(body_len)?;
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
    body.checked_capacity(count, 16)?;
    let mut assertions = Vec::with_capacity(count);
    for _ in 0..count {
        assertions.push(decode_assertion(&mut body, symbols)?);
    }
    body.finish_exact()?;

    Ok((assertions, reader.position()))
}
