use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, Identity, KindId, Literal, RoleId,
};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::{
    DEFAULT_BLOB_CHUNK_SIZE, DEFAULT_INLINE_BLOB_THRESHOLD, MemVfs, blob_filename,
};

#[test]
fn blob_inline_vs_external_and_dedup() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(Identity::from_label("blob-inline-test"));
    let engine = AxiomEngine::open(vfs, cfg).unwrap();

    // Small payload stays inline.
    let small = vec![0x42u8; DEFAULT_INLINE_BLOB_THRESHOLD];
    let small_atom = engine.put_blob(&small).unwrap();
    assert!(matches!(small_atom, Atom::Lit(Literal::Bytes(_))));
    assert_eq!(engine.get_blob(&small_atom).unwrap(), small);

    // Payload larger than 4 KiB goes to `.axblob` CAS.
    let large: Vec<u8> = (0..(200 * 1024))
        .map(|i| ((i * 37 + 13) & 0xff) as u8)
        .collect();
    let ref1 = engine.put_blob(&large).unwrap();
    let Atom::Lit(Literal::BlobRef {
        sha256,
        byte_len,
        chunk_size,
    }) = ref1
    else {
        panic!("expected BlobRef");
    };
    assert_eq!(byte_len, large.len() as u64);
    assert_eq!(chunk_size, DEFAULT_BLOB_CHUNK_SIZE);
    assert_eq!(engine.get_blob(&ref1).unwrap(), large);

    // Putting identical content deduplicates without error.
    let meta = engine
        .storage()
        .blob_store()
        .put(&large, DEFAULT_BLOB_CHUNK_SIZE)
        .unwrap();
    assert!(meta.deduplicated);
    assert_eq!(meta.sha256, sha256);

    // Empty blob forced external round-trips cleanly.
    let empty_ref = engine.put_blob_forced(&[], 1024).unwrap();
    assert_eq!(engine.get_blob(&empty_ref).unwrap(), Vec::<u8>::new());
}

#[test]
fn blob_corruption_detection_and_gc_sweep() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(Identity::from_label("blob-gc-test"));
    let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
    let main = engine.main_frame();
    let scratch = FrameId::from_label("scratch");
    let actor = Identity::from_label("actor");
    let k_asset = KindId::from_label("asset:bin");
    let r_subj = RoleId::from_label("subject");
    let r_data = RoleId::from_label("data");

    engine.fork(main, scratch).unwrap();

    let kept_data = vec![0xAAu8; 70 * 1024];
    let drop_data = vec![0xBBu8; 70 * 1024];
    let kept_atom = engine.put_blob(&kept_data).unwrap();
    let drop_atom = engine.put_blob(&drop_data).unwrap();

    let Atom::Lit(Literal::BlobRef {
        sha256: kept_hash, ..
    }) = kept_atom
    else {
        panic!("expected BlobRef");
    };
    let Atom::Lit(Literal::BlobRef {
        sha256: drop_hash, ..
    }) = drop_atom
    else {
        panic!("expected BlobRef");
    };

    let ts1 = engine.clock().tick(10);
    let a_kept = Assertion::builder(
        AssertionId::from_label("a:kept"),
        k_asset,
        AssertionOp::Assert,
        ts1,
        actor,
    )
    .bind(r_subj, Atom::reference(Identity::from_label("e1")))
    .bind(r_data, kept_atom.clone())
    .build()
    .unwrap();

    let ts2 = engine.clock().tick(11);
    let a_drop = Assertion::builder(
        AssertionId::from_label("a:drop"),
        k_asset,
        AssertionOp::Assert,
        ts2,
        actor,
    )
    .bind(r_subj, Atom::reference(Identity::from_label("e2")))
    .bind(r_data, drop_atom.clone())
    .build()
    .unwrap();

    engine.append(main, a_kept).unwrap();
    engine.append(scratch, a_drop).unwrap();
    engine.seal_segment().unwrap();

    // Reopen and verify durability of BlobRef + external file.
    drop(engine);
    let mut engine = AxiomEngine::open(vfs.clone(), cfg).unwrap();
    assert_eq!(engine.get_blob(&kept_atom).unwrap(), kept_data);
    assert_eq!(engine.get_blob(&drop_atom).unwrap(), drop_data);

    // Drop scratch frame and run gc_compact -> unreferenced blob is reclaimed.
    engine.drop_frame(scratch).unwrap();
    engine.gc_compact().unwrap();
    assert!(engine.storage().blob_store().exists(&kept_hash));
    assert!(!engine.storage().blob_store().exists(&drop_hash));
    assert_eq!(engine.get_blob(&kept_atom).unwrap(), kept_data);

    // Flip a bit in the surviving blob payload and verify corruption is caught.
    let kept_file = blob_filename(&kept_hash);
    vfs.inject_bit_flip(&kept_file, 64, 0).unwrap();
    assert!(engine.get_blob(&kept_atom).is_err());
}
