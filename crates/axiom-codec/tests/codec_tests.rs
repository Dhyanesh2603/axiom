use std::collections::{BTreeMap, BTreeSet};

use axiom_codec::{
    ByteReader, ByteWriter, CodecError, SEGMENT_FOOTER_LEN, SEGMENT_HEADER_LEN, SegmentFooter,
    SegmentHeader, SymbolTable, WAL_HEADER_LEN, WalHeader, WalRecord, WalRecordKind, crc32c,
    crc32c_append, decode_assertion, decode_assertion_block, decode_symbol_table_block,
    decode_uvarint, encode_assertion, encode_assertion_block, encode_symbol_table_block,
    encode_uvarint,
};
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, HlcTimestamp, Identity, KindId, RoleId,
    ValidInterval,
};
use proptest::prelude::*;

#[test]
fn crc32c_matches_rfc3720_vector_and_incremental_append() {
    assert_eq!(crc32c(b"123456789"), 0xe306_9283);
    assert_eq!(crc32c(b""), 0x0000_0000);

    let partial = crc32c(b"12345");
    assert_eq!(crc32c_append(partial, b"6789"), 0xe306_9283);
}

#[test]
fn uvarint_roundtrip_and_invalid_forms() {
    let values = [
        0u64,
        1,
        127,
        128,
        16_383,
        16_384,
        u32::MAX as u64,
        u64::MAX - 1,
        u64::MAX,
    ];
    for val in values {
        let mut buf = Vec::new();
        encode_uvarint(val, &mut buf);
        let (decoded, consumed) = decode_uvarint(&buf).unwrap();
        assert_eq!(decoded, val);
        assert_eq!(consumed, buf.len());
    }

    // Non-minimal encoding of 1 as [0x81, 0x00]
    assert!(matches!(
        decode_uvarint(&[0x81, 0x00]),
        Err(CodecError::InvalidVarint)
    ));
    // Overflow on 10th byte (> 1)
    let mut overflow = [0x80u8; 10];
    overflow[9] = 0x02;
    assert!(matches!(
        decode_uvarint(&overflow),
        Err(CodecError::InvalidVarint)
    ));
    // More than 10 bytes
    let too_long = [0x80u8; 11];
    assert!(matches!(
        decode_uvarint(&too_long),
        Err(CodecError::InvalidVarint)
    ));
    // Truncated continuation byte
    assert!(matches!(
        decode_uvarint(&[0x80]),
        Err(CodecError::UnexpectedEof { .. })
    ));
}

#[test]
fn framing_exact_sizes_and_roundtrips() {
    let db_id = Identity::from_label("db:axiom-test");
    let wal_hdr = WalHeader::new(db_id, 7);
    let encoded_wal_hdr = wal_hdr.encode();
    assert_eq!(encoded_wal_hdr.len(), WAL_HEADER_LEN);
    assert_eq!(WAL_HEADER_LEN, 32);
    assert_eq!(WalHeader::decode(&encoded_wal_hdr).unwrap(), wal_hdr);

    let wal_rec = WalRecord {
        kind: WalRecordKind::BatchCommit,
        lsn: 42,
        payload: b"axiom-payload".to_vec(),
    };
    let encoded_rec = wal_rec.encode().unwrap();
    let (decoded_rec, consumed) = WalRecord::decode(&encoded_rec).unwrap();
    assert_eq!(consumed, encoded_rec.len());
    assert_eq!(decoded_rec, wal_rec);

    let seg_hdr = SegmentHeader::new(
        101,
        HlcTimestamp::new(1000, 0, 1),
        HlcTimestamp::new(2000, 5, 1),
    );
    let encoded_seg_hdr = seg_hdr.encode();
    assert_eq!(encoded_seg_hdr.len(), SEGMENT_HEADER_LEN);
    assert_eq!(SEGMENT_HEADER_LEN, 64);
    assert_eq!(SegmentHeader::decode(&encoded_seg_hdr).unwrap(), seg_hdr);

    let seg_ftr = SegmentFooter {
        block_dir_offset: 0,
        symbol_table_offset: 4096,
        assertion_count: 128,
        block_count: 4,
        frontier_digest: [0xab; 32],
    };
    let encoded_seg_ftr = seg_ftr.encode();
    assert_eq!(encoded_seg_ftr.len(), SEGMENT_FOOTER_LEN);
    assert_eq!(SEGMENT_FOOTER_LEN, 72);
    assert_eq!(SegmentFooter::decode(&encoded_seg_ftr).unwrap(), seg_ftr);
}

#[test]
fn exhaustive_single_bit_flip_detection_across_all_frames() {
    let mut symbols = SymbolTable::new();
    symbols.intern(KindId::from_label("k:doc").as_identity(), Some("k:doc"));
    symbols.intern(
        RoleId::from_label("r:subject").as_identity(),
        Some("r:subject"),
    );
    symbols.intern(RoleId::from_label("r:value").as_identity(), Some("r:value"));

    let sample_assertion = Assertion::builder(
        AssertionId::from_label("a1"),
        KindId::from_label("k:doc"),
        AssertionOp::Assert,
        HlcTimestamp::new(1234, 5, 9),
        Identity::from_label("actor:1"),
    )
    .bind(
        RoleId::from_label("r:subject"),
        Atom::reference(Identity::from_label("doc:1")),
    )
    .bind(RoleId::from_label("r:value"), Atom::utf8("Hello Axiom"))
    .supersede(AssertionId::from_label("a0"))
    .cause(AssertionId::from_label("c0"))
    .build()
    .unwrap();

    // 1. WalHeader
    let buf = WalHeader::new(Identity::from_label("db"), 3).encode();
    assert_all_single_bit_flips_fail(&buf, |b| WalHeader::decode(b).map(|_| ()));

    // 2. WalRecord
    let buf = WalRecord {
        kind: WalRecordKind::FrameMerge,
        lsn: 99,
        payload: b"merge-bytes".to_vec(),
    }
    .encode()
    .unwrap();
    assert_all_single_bit_flips_fail(&buf, |b| WalRecord::decode(b).map(|_| ()));

    // 3. SegmentHeader
    let buf =
        SegmentHeader::new(9, HlcTimestamp::new(10, 1, 1), HlcTimestamp::new(20, 2, 1)).encode();
    assert_all_single_bit_flips_fail(&buf, |b| SegmentHeader::decode(b).map(|_| ()));

    // 4. SegmentFooter
    let buf = SegmentFooter {
        block_dir_offset: 64,
        symbol_table_offset: 1024,
        assertion_count: 1,
        block_count: 1,
        frontier_digest: [0x55; 32],
    }
    .encode();
    assert_all_single_bit_flips_fail(&buf, |b| SegmentFooter::decode(b).map(|_| ()));

    // 5. SymbolTableBlock
    let buf = encode_symbol_table_block(&symbols).unwrap();
    assert_all_single_bit_flips_fail(&buf, |b| decode_symbol_table_block(b).map(|_| ()));

    // 6. AssertionBlock
    let buf = encode_assertion_block(&[sample_assertion], &mut symbols).unwrap();
    assert_all_single_bit_flips_fail(&buf, |b| decode_assertion_block(b, &symbols).map(|_| ()));
}

#[test]
fn rejects_non_canonical_binding_order() {
    let mut symbols = SymbolTable::new();
    let k = KindId::from_label("k:test");
    let r0 = RoleId::from_label("r:0");
    let r1 = RoleId::from_label("r:1");
    let sk = symbols.intern(k.as_identity(), None);
    let sr0 = symbols.intern(r0.as_identity(), None);
    let sr1 = symbols.intern(r1.as_identity(), None);
    assert!(sr0 < sr1);

    let mut w = ByteWriter::new();
    w.write_identity(AssertionId::from_u128(1).as_identity());
    w.write_u32_le(sk.0);
    w.write_u8(0); // Assert
    w.write_uvarint(2); // 2 bindings in reversed order!
    w.write_u32_le(sr1.0);
    w.write_u8(1); // Null
    w.write_u32_le(sr0.0);
    w.write_u8(1); // Null
    w.write_uvarint(0); // supersedes
    w.write_uvarint(0); // causes
    w.write_i64_le(1);
    w.write_i64_le(10);
    w.write_hlc(HlcTimestamp::new(1, 0, 1));
    w.write_identity(Identity::from_u128(9));

    let bytes = w.into_bytes();
    let mut r = ByteReader::new(&bytes);
    assert!(matches!(
        decode_assertion(&mut r, &symbols),
        Err(CodecError::NonCanonicalOrder {
            context: "bindings"
        })
    ));
}

fn assert_all_single_bit_flips_fail<F>(original: &[u8], decode_fn: F)
where
    F: Fn(&[u8]) -> Result<(), CodecError>,
{
    let mut corrupted = original.to_vec();
    for byte_idx in 0..original.len() {
        for bit in 0..8u8 {
            corrupted[byte_idx] ^= 1 << bit;
            let res = decode_fn(&corrupted);
            assert!(
                res.is_err(),
                "bit flip at byte {byte_idx} bit {bit} was NOT detected!"
            );
            corrupted[byte_idx] ^= 1 << bit;
        }
    }
}

fn arb_atom() -> impl Strategy<Value = Atom> {
    prop_oneof![
        any::<u128>().prop_map(|v| Atom::Ref(Identity::from_u128(v))),
        Just(Atom::Lit(axiom_core::Literal::Null)),
        any::<bool>().prop_map(Atom::bool),
        any::<i64>().prop_map(Atom::int64),
        any::<u64>().prop_map(Atom::uint64),
        any::<f64>().prop_map(Atom::float64),
        any::<i128>().prop_map(Atom::decimal128),
        any::<i64>().prop_map(Atom::timestamp),
        ".{0,48}".prop_map(Atom::utf8),
        prop::collection::vec(any::<u8>(), 0..48).prop_map(Atom::bytes),
        prop::collection::vec(any::<f32>(), 0..16).prop_map(Atom::vec_f32),
        ([any::<u8>(); 32], any::<u64>(), 1u32..1_048_576u32).prop_map(
            |(sha256, byte_len, chunk_size)| Atom::blob_ref(sha256, byte_len, chunk_size)
        ),
    ]
}

fn arb_assertion() -> impl Strategy<Value = Assertion> {
    (
        any::<u128>(),
        (0u128..8).prop_map(KindId::from_u128),
        prop_oneof![Just(AssertionOp::Assert), Just(AssertionOp::Retract)],
        prop::collection::btree_map((0u128..12).prop_map(RoleId::from_u128), arb_atom(), 1..=6),
        prop::collection::btree_set(any::<u128>().prop_map(AssertionId::from_u128), 0..=4),
        prop::collection::btree_set(any::<u128>().prop_map(AssertionId::from_u128), 0..=4),
        any::<i64>(),
        1u64..100_000,
        (any::<u64>(), any::<u32>(), any::<u32>()),
        any::<u128>(),
    )
        .prop_map(
            |(aid_raw, kind, op, bindings, mut supersedes, mut causes, start, span, hlc, prov)| {
                let aid = AssertionId::from_u128(aid_raw);
                supersedes.remove(&aid);
                causes.remove(&aid);
                let safe_start = start.min(i64::MAX - 1);
                let end = safe_start
                    .saturating_add(i64::try_from(span).unwrap_or(100))
                    .max(safe_start + 1);
                let t_valid = ValidInterval::new(safe_start, end).expect("start < end");
                let t_assert = HlcTimestamp::new(hlc.0, hlc.1, hlc.2);
                Assertion {
                    aid,
                    kind,
                    op,
                    bindings: bindings.into_iter().collect::<BTreeMap<_, _>>(),
                    supersedes: supersedes.into_iter().collect::<BTreeSet<_>>(),
                    causes: causes.into_iter().collect::<BTreeSet<_>>(),
                    t_valid,
                    t_assert,
                    provenance: Identity::from_u128(prov),
                }
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(10_000))]

    #[test]
    fn assertion_roundtrip_10k_cases(assertion in arb_assertion()) {
        let mut symbols = SymbolTable::new();
        let mut writer = ByteWriter::new();
        encode_assertion(&assertion, &mut symbols, &mut writer).unwrap();
        let encoded = writer.into_bytes();

        // Verify symbol table round-trips too.
        let sym_block = encode_symbol_table_block(&symbols).unwrap();
        let (decoded_symbols, sym_consumed) = decode_symbol_table_block(&sym_block).unwrap();
        prop_assert_eq!(sym_consumed, sym_block.len());
        prop_assert_eq!(&decoded_symbols, &symbols);

        let mut reader = ByteReader::new(&encoded);
        let decoded = decode_assertion(&mut reader, &decoded_symbols).unwrap();
        reader.finish_exact().unwrap();
        prop_assert_eq!(decoded, assertion);
    }
}
