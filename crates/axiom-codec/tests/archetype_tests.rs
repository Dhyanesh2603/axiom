use std::collections::BTreeSet;

use axiom_codec::{
    BlockDirEntry, BlockKind, SymbolTable, archetype_signature_of, decode_archetype_block,
    decode_block_directory, encode_archetype_block, encode_block_directory,
};
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, HlcTimestamp, Identity, KindId, Literal, RoleId,
    ValidInterval,
};

#[test]
fn archetype_block_roundtrips_all_atom_variants_and_causal_edges() {
    let mut symbols = SymbolTable::new();
    let actor = Identity::from_label("actor:1");
    let k = KindId::from_label("k:all");

    let make = |i: u128| {
        let aid = AssertionId::from_u128(i + 10);
        let mut b = Assertion::builder(
            aid,
            k,
            if i.is_multiple_of(2) {
                AssertionOp::Assert
            } else {
                AssertionOp::Retract
            },
            HlcTimestamp::new(1000 + i as u64, (i % 5) as u32, 1),
            actor,
        )
        .bind(
            RoleId::from_label("r0_ref"),
            Atom::reference(Identity::from_u128(i % 2)),
        )
        .bind(RoleId::from_label("r1_null"), Atom::Lit(Literal::Null))
        .bind(
            RoleId::from_label("r2_bool"),
            Atom::bool(i.is_multiple_of(3)),
        )
        .bind(
            RoleId::from_label("r3_i64"),
            Atom::int64(-50 + i as i64 * 10),
        )
        .bind(RoleId::from_label("r4_u64"), Atom::uint64(1000 + i as u64))
        .bind(RoleId::from_label("r5_f64"), Atom::float64(i as f64 * 0.25))
        .bind(
            RoleId::from_label("r6_dec"),
            Atom::decimal128(i as i128 - 5),
        )
        .bind(RoleId::from_label("r7_ts"), Atom::timestamp(500 + i as i64))
        .bind(
            RoleId::from_label("r8_str"),
            Atom::utf8(if i.is_multiple_of(2) {
                "shared"
            } else {
                "other"
            }),
        )
        .bind(
            RoleId::from_label("r9_bytes"),
            Atom::bytes(vec![i as u8, 42]),
        )
        .bind(
            RoleId::from_label("r10_vec"),
            Atom::vec_f32(vec![1.0, i as f32]),
        );

        if i > 0 {
            b = b.supersede(AssertionId::from_u128(i + 9));
        }
        if i > 1 {
            b = b.cause(AssertionId::from_u128(i + 8));
        }
        if i % 2 == 1 {
            b = b.valid_interval(ValidInterval::new(10, 50 + i as i64).unwrap());
        }
        b.build().unwrap()
    };

    let assertions: Vec<Assertion> = (0..12u128).map(make).collect();
    let sig = archetype_signature_of(&assertions[0], &mut symbols);
    let encoded = encode_archetype_block(&sig, &assertions, &mut symbols).unwrap();
    let (decoded, consumed) = decode_archetype_block(&encoded, &symbols).unwrap();
    assert_eq!(consumed, encoded.len());
    assert_eq!(decoded, assertions);

    // Bit-flip corruption must fail.
    let mut bad = encoded.clone();
    let mid = bad.len() / 2;
    bad[mid] ^= 0x01;
    assert!(decode_archetype_block(&bad, &symbols).is_err());

    // BlockDirectory round-trip and bit-flip rejection.
    let dir = vec![
        BlockDirEntry {
            offset: 64,
            len: 512,
            kind: BlockKind::Archetype,
            entry_count: 12,
        },
        BlockDirEntry {
            offset: 576,
            len: 128,
            kind: BlockKind::Raw,
            entry_count: 2,
        },
    ];
    let dir_bytes = encode_block_directory(&dir).unwrap();
    let (decoded_dir, dir_consumed) = decode_block_directory(&dir_bytes).unwrap();
    assert_eq!(dir_consumed, dir_bytes.len());
    assert_eq!(decoded_dir, dir);

    let mut bad_dir = dir_bytes;
    bad_dir[10] ^= 0x80;
    assert!(decode_block_directory(&bad_dir).is_err());

    // Keep unused import warning away cleanly.
    let ids: BTreeSet<_> = decoded.iter().map(|a| a.aid).collect();
    assert_eq!(ids.len(), 12);
}
