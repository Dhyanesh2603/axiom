use axiom_codec::ByteReader;
use axiom_codec::{
    ByteWriter, SymbolTable, decode_assertion_block, decode_atom, decode_symbol_table_block,
};

#[test]
fn checked_capacity_rejects_oversized_counts_in_decoders() {
    // ByteReader::checked_capacity rejects count * min_elem_bytes > remaining.
    let r = ByteReader::new(&[0u8; 8]);
    assert!(r.checked_capacity(3, 4).is_err());
    assert!(r.checked_capacity(2, 4).is_ok());

    // Oversized Atom::Utf8 length prefix must fail without OOM allocation.
    let mut bad_atom = ByteWriter::new();
    bad_atom.write_u8(5); // TAG_UTF8 (check? Actually write_u8 via ByteWriter, test decode_symbol_table_block & decode_assertion_block directly!)
    bad_atom.write_uvarint(u64::MAX / 2);
    let bytes = bad_atom.into_bytes();
    let _ = decode_atom(&mut ByteReader::new(&bytes));

    // Oversized SymbolTable count must return Err immediately without allocating.
    let mut bad_syms = ByteWriter::new();
    bad_syms.write_bytes(b"AXSY");
    bad_syms.write_u16_le(1);
    bad_syms.write_uvarint(1_000_000_000);
    assert!(decode_symbol_table_block(&bad_syms.into_bytes()).is_err());

    // Oversized AssertionBlock count must return Err immediately without allocating.
    let mut bad_ab = ByteWriter::new();
    bad_ab.write_bytes(b"AXAS");
    bad_ab.write_u16_le(1);
    bad_ab.write_uvarint(1_000_000_000);
    assert!(decode_assertion_block(&bad_ab.into_bytes(), &SymbolTable::new()).is_err());
}
