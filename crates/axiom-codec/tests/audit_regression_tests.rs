use axiom_codec::{
    ByteReader, ByteWriter, SymbolTable, crc32c, decode_archetype_block, decode_assertion_block,
    decode_atom, decode_symbol_table_block,
};
use axiom_core::Identity;

fn wrap_block(body: &[u8]) -> Vec<u8> {
    let mut out = ByteWriter::with_capacity(8 + body.len());
    out.write_u32_le(body.len() as u32);
    out.write_bytes(body);
    out.write_u32_le(crc32c(body));
    out.into_bytes()
}

#[test]
fn checked_capacity_rejects_oversized_counts_in_decoders() {
    let r = ByteReader::new(&[0u8; 8]);
    assert!(r.checked_capacity(3, 4).is_err());
    assert!(r.checked_capacity(2, 4).is_ok());

    // TAG_UTF8 = 8 with oversized byte length fails cleanly.
    let mut bad_atom = ByteWriter::new();
    bad_atom.write_u8(8);
    bad_atom.write_uvarint(u64::MAX / 2);
    let atom_bytes = bad_atom.into_bytes();
    assert!(decode_atom(&mut ByteReader::new(&atom_bytes)).is_err());

    // Valid-CRC SymbolTableBlock with oversized count hits checked logic instead of bogus magic.
    let mut sym_body = ByteWriter::new();
    sym_body.write_u32_le(1_000_000_000);
    assert!(decode_symbol_table_block(&wrap_block(&sym_body.into_bytes())).is_err());

    // Valid-CRC AssertionBlock with oversized count returns Err immediately.
    let mut ab_body = ByteWriter::new();
    ab_body.write_uvarint(1_000_000_000);
    assert!(
        decode_assertion_block(&wrap_block(&ab_body.into_bytes()), &SymbolTable::new()).is_err()
    );
}

#[test]
fn archetype_decoder_rejects_decompression_bomb_cell_count() {
    let mut syms = SymbolTable::new();
    let k = syms.intern(Identity::from_label("k:bomb"), Some("k:bomb"));
    let mut body = ByteWriter::new();
    body.write_u32_le(1000);
    body.write_u32_le(k.0);
    body.write_uvarint(5000); // 1000 * 5000 = 5_000_000 > MAX_ARCHETYPE_CELLS (4_000_000)
    body.write_bytes(&vec![0u8; 26_000]);
    assert!(decode_archetype_block(&wrap_block(&body.into_bytes()), &syms).is_err());
}
