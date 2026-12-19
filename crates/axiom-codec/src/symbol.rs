//! Bidirectional interned symbol table mapping 128-bit `Identity` values to compact `u32` IDs.

use std::collections::BTreeMap;

use axiom_core::Identity;

use crate::crc32c::crc32c;
use crate::cursor::{ByteReader, ByteWriter};
use crate::error::CodecError;

/// Compact interned identifier for a `KindId` or `RoleId` inside segment/WAL encodings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(pub u32);

/// Entry stored inside a `SymbolTableBlock`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SymbolEntry {
    id: Identity,
    label: Option<String>,
}

/// Bidirectional table mapping 128-bit [`Identity`] anchors to compact [`SymbolId`] (`u32`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolTable {
    id_to_sym: BTreeMap<Identity, SymbolId>,
    sym_to_entry: BTreeMap<SymbolId, SymbolEntry>,
    next_sym: u32,
}

impl SymbolTable {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.sym_to_entry.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.sym_to_entry.is_empty()
    }

    /// Returns the existing [`SymbolId`] for `id`, or assigns the next sequential `u32`.
    pub fn intern(&mut self, id: Identity, label: Option<&str>) -> SymbolId {
        if let Some(&existing) = self.id_to_sym.get(&id) {
            if let Some(new_label) = label
                && let Some(entry) = self.sym_to_entry.get_mut(&existing)
                && entry.label.is_none()
            {
                entry.label = Some(new_label.to_owned());
            }
            return existing;
        }
        let sym = SymbolId(self.next_sym);
        self.next_sym = self
            .next_sym
            .checked_add(1)
            .expect("symbol table u32 overflow");
        self.id_to_sym.insert(id, sym);
        self.sym_to_entry.insert(
            sym,
            SymbolEntry {
                id,
                label: label.map(ToOwned::to_owned),
            },
        );
        sym
    }

    /// Inserts an explicit `(sym, id, label)` mapping (used during recovery/replay).
    pub fn insert_explicit(
        &mut self,
        sym: SymbolId,
        id: Identity,
        label: Option<String>,
    ) -> Result<(), CodecError> {
        if self.sym_to_entry.contains_key(&sym) || self.id_to_sym.contains_key(&id) {
            return Err(CodecError::DuplicateSymbol(sym));
        }
        self.id_to_sym.insert(id, sym);
        self.sym_to_entry.insert(sym, SymbolEntry { id, label });
        if sym.0 >= self.next_sym {
            self.next_sym = sym.0.checked_add(1).ok_or(CodecError::LengthOverflow)?;
        }
        Ok(())
    }

    #[inline]
    pub fn lookup_sym(&self, id: Identity) -> Option<SymbolId> {
        self.id_to_sym.get(&id).copied()
    }

    #[inline]
    pub fn resolve(&self, sym: SymbolId) -> Result<Identity, CodecError> {
        self.sym_to_entry
            .get(&sym)
            .map(|e| e.id)
            .ok_or(CodecError::UnknownSymbol(sym))
    }

    #[inline]
    pub fn label_of(&self, sym: SymbolId) -> Option<&str> {
        self.sym_to_entry.get(&sym).and_then(|e| e.label.as_deref())
    }

    /// Iterates over all entries in canonical ascending `SymbolId` order.
    pub fn iter(&self) -> impl Iterator<Item = (SymbolId, Identity, Option<&str>)> {
        self.sym_to_entry
            .iter()
            .map(|(&sym, entry)| (sym, entry.id, entry.label.as_deref()))
    }
}

/// Encodes a `SymbolTable` as a checksummed `SymbolTableBlock`:
/// `block_len: u32 | symbol_count: u32 | entries* | block_crc32c: u32`.
pub fn encode_symbol_table_block(table: &SymbolTable) -> Result<Vec<u8>, CodecError> {
    let mut body = ByteWriter::new();
    let count = u32::try_from(table.len()).map_err(|_| CodecError::LengthOverflow)?;
    body.write_u32_le(count);

    for (sym, id, label) in table.iter() {
        body.write_u32_le(sym.0);
        body.write_identity(id);
        let label_bytes = label.unwrap_or("").as_bytes();
        body.write_uvarint(label_bytes.len() as u64);
        body.write_bytes(label_bytes);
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

/// Decodes and CRC32C-verifies a `SymbolTableBlock`, returning `(table, bytes_consumed)`.
pub fn decode_symbol_table_block(input: &[u8]) -> Result<(SymbolTable, usize), CodecError> {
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
    let mut table = SymbolTable::new();
    let mut prev_sym: Option<u32> = None;

    for _ in 0..count {
        let sym_raw = body.read_u32_le()?;
        if let Some(prev) = prev_sym
            && sym_raw <= prev
        {
            return Err(CodecError::NonCanonicalOrder {
                context: "symbol_table",
            });
        }
        prev_sym = Some(sym_raw);
        let id = body.read_identity()?;
        let label_len =
            usize::try_from(body.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        let label_bytes = body.read_slice(label_len)?;
        let label = if label_bytes.is_empty() {
            None
        } else {
            Some(
                std::str::from_utf8(label_bytes)
                    .map_err(|_| CodecError::InvalidUtf8)?
                    .to_owned(),
            )
        };
        table.insert_explicit(SymbolId(sym_raw), id, label)?;
    }
    body.finish_exact()?;

    Ok((table, reader.position()))
}
