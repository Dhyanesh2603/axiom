use std::time::{SystemTime, UNIX_EPOCH};

use axiom_codec::{WAL_HEADER_LEN, WalRecordKind};
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, HlcClock, Identity, KindId, PolicyId,
    RoleId,
};
use axiom_storage::{
    FrameDescriptor, Manifest, MemVfs, OsVfs, StorageError, StorageManager, Vfs, WAL_FILENAME, Wal,
    load_latest_manifest, read_segment, segment_filename, write_manifest, write_segment,
};

fn make_assertion(idx: u128, clock: &mut HlcClock) -> Assertion {
    Assertion::builder(
        AssertionId::from_u128(idx + 1),
        KindId::from_label("attr:value"),
        AssertionOp::Assert,
        clock.tick(1000 + idx as u64),
        Identity::from_label("actor:test"),
    )
    .bind(
        RoleId::from_label("subject"),
        Atom::reference(Identity::from_u128(idx / 3 + 1)),
    )
    .bind(RoleId::from_label("value"), Atom::utf8(format!("v-{idx}")))
    .build()
    .unwrap()
}

#[test]
fn wal_exhaustive_byte_boundary_torn_write_recovery() {
    let db_id = Identity::from_label("db:torn-test");
    let base_vfs = MemVfs::new();
    let (mut wal, initial) = Wal::open_or_create(base_vfs.clone(), db_id, 1, 1).unwrap();
    assert!(initial.records.is_empty());

    let mut record_end_offsets = Vec::new();
    let mut payloads = Vec::new();
    for i in 0..5u64 {
        let payload = format!("record-payload-{i}-data").into_bytes();
        wal.append_record(WalRecordKind::BatchCommit, payload.clone())
            .unwrap();
        let len = base_vfs.read_all(WAL_FILENAME).unwrap().len();
        record_end_offsets.push(len);
        payloads.push(payload);
    }

    let full_bytes = base_vfs.read_all(WAL_FILENAME).unwrap();

    // Test every single possible byte truncation point from WAL_HEADER_LEN to full length.
    for cut in WAL_HEADER_LEN..=full_bytes.len() {
        let vfs = MemVfs::new();
        vfs.write_all(WAL_FILENAME, &full_bytes).unwrap();
        vfs.sync_file(WAL_FILENAME).unwrap();
        vfs.sync_dir().unwrap();
        vfs.inject_torn_write(WAL_FILENAME, cut).unwrap();

        let (recovered_wal, recovery) = Wal::open_or_create(vfs.clone(), db_id, 1, 1).unwrap();
        let expected_count = record_end_offsets.iter().filter(|&&end| end <= cut).count();
        assert_eq!(
            recovery.records.len(),
            expected_count,
            "cut={cut} recovered wrong prefix length"
        );
        for (i, rec) in recovery.records.iter().enumerate() {
            assert_eq!(rec.payload, payloads[i]);
            assert_eq!(rec.lsn, (i + 1) as u64);
        }

        let expected_valid_len = if expected_count == 0 {
            WAL_HEADER_LEN
        } else {
            record_end_offsets[expected_count - 1]
        };
        assert_eq!(recovery.truncated_bytes, cut - expected_valid_len);
        assert_eq!(
            vfs.read_all(WAL_FILENAME).unwrap().len(),
            expected_valid_len
        );
        assert_eq!(recovered_wal.next_lsn(), (expected_count + 1) as u64);
    }
}

#[test]
fn multi_block_segment_roundtrip_and_corruption_detection() {
    let vfs = MemVfs::new();
    let mut clock = HlcClock::new(1);
    let assertions: Vec<Assertion> = (0..600u128)
        .map(|i| make_assertion(i, &mut clock))
        .collect();

    let (header, footer) = write_segment(&vfs, 7, &assertions, 128).unwrap();
    assert_eq!(header.segment_id, 7);
    assert_eq!(footer.assertion_count, 600);
    assert_eq!(footer.block_count, 5);

    let loaded = read_segment(&vfs, 7).unwrap();
    assert_eq!(loaded.assertions, assertions);
    assert_eq!(loaded.footer, footer);

    let seg_name = segment_filename(7);
    let raw_len = vfs.read_all(&seg_name).unwrap().len();
    let sym_offset = footer.symbol_table_offset as usize;
    let footer_offset = raw_len - axiom_codec::SEGMENT_FOOTER_LEN;

    // Flip 1 bit in header, assertion block, symbol table, and footer.
    for offset in [10, 100, sym_offset + 6, footer_offset + 20] {
        let corrupted_vfs = MemVfs::new();
        corrupted_vfs
            .write_all(&seg_name, &vfs.read_all(&seg_name).unwrap())
            .unwrap();
        corrupted_vfs.sync_file(&seg_name).unwrap();
        corrupted_vfs.sync_dir().unwrap();
        corrupted_vfs.inject_bit_flip(&seg_name, offset, 3).unwrap();
        assert!(
            read_segment(&corrupted_vfs, 7).is_err(),
            "corruption at offset {offset} was not caught"
        );
    }
}

#[test]
fn manifest_generation_fallback_and_tmp_ignored() {
    let vfs = MemVfs::new();
    let db_id = Identity::from_label("db:manifest");

    let mut m1 = Manifest::initial(db_id);
    m1.generation = 1;
    m1.segments = vec![1];
    write_manifest(&vfs, &m1).unwrap();

    // Simulate a corrupt gen 2 written on disk alongside gen 1 and a stray .tmp file.
    let mut m2 = m1.clone();
    m2.generation = 2;
    m2.segments = vec![1, 2];
    let mut m2_bytes = m2.encode();
    m2_bytes[12] ^= 0x40;
    vfs.write_all("manifest-0000000000000002.axman", &m2_bytes)
        .unwrap();
    vfs.sync_file("manifest-0000000000000002.axman").unwrap();
    vfs.write_all("manifest-0000000000000003.axman.tmp", b"partial")
        .unwrap();
    vfs.sync_dir().unwrap();

    let latest = load_latest_manifest(&vfs).unwrap().unwrap();
    assert_eq!(latest.generation, 1);
    assert_eq!(latest.segments, vec![1]);
}

#[test]
fn storage_manager_lifecycle_memvfs_crash_and_seal() {
    let db_id = Identity::from_label("db:lifecycle-mem");
    let vfs = MemVfs::new();
    let main = FrameId::from_label("frame:main");
    let mut clock = HlcClock::new(1);

    let (mut store, rec0) = StorageManager::open_or_create(vfs.clone(), db_id).unwrap();
    assert!(rec0.segments.is_empty());
    assert!(rec0.replayed_batches.is_empty());

    let batch1: Vec<Assertion> = (0..5u128).map(|i| make_assertion(i, &mut clock)).collect();
    store.commit_assertions(main, &batch1).unwrap();

    let frame_desc = FrameDescriptor {
        fid: FrameId::from_label("frame:draft"),
        base: Some(main),
        cut: vec![batch1[4].aid],
        overlay: Vec::new(),
        valid_at: None,
        policy: PolicyId::from_label("policy:default"),
        read_only: false,
    };
    store.commit_frame_create(&frame_desc).unwrap();

    // Inject sync failure on an uncommitted batch — verify crash drops it cleanly.
    let unsynced_batch = vec![make_assertion(999, &mut clock)];
    vfs.fail_next_sync();
    assert!(matches!(
        store.commit_assertions(main, &unsynced_batch),
        Err(StorageError::InjectedFault(_))
    ));
    vfs.simulate_crash();

    // Reopen after crash: batch1 and frame_desc survive; unsynced batch is gone.
    let (mut store, rec1) = StorageManager::open_or_create(vfs.clone(), db_id).unwrap();
    assert_eq!(rec1.replayed_batches.len(), 1);
    assert_eq!(rec1.replayed_batches[0].assertions, batch1);
    assert_eq!(rec1.replayed_frames, vec![frame_desc.clone()]);

    // Seal batch1 into immutable segment 1, then commit batch2 in the new WAL epoch.
    let seg_id = store
        .seal_segment(&batch1, vec![frame_desc.clone()])
        .unwrap();
    assert_eq!(seg_id, 1);

    let batch2 = vec![
        make_assertion(10, &mut clock),
        make_assertion(11, &mut clock),
    ];
    store.commit_assertions(frame_desc.fid, &batch2).unwrap();

    // Reopen again: segment 1 holds batch1, manifest holds frame_desc, WAL replays batch2 only.
    let (_store, rec2) = StorageManager::open_or_create(vfs, db_id).unwrap();
    assert_eq!(rec2.segments.len(), 1);
    assert_eq!(rec2.segments[0].assertions, batch1);
    assert_eq!(rec2.manifest.frames, vec![frame_desc]);
    assert_eq!(rec2.replayed_batches.len(), 1);
    assert_eq!(rec2.replayed_batches[0].assertions, batch2);
}

#[test]
fn storage_manager_lifecycle_real_os_vfs() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("axiom-storage-test-{nonce}"));
    let db_id = Identity::from_label("db:lifecycle-os");
    let main = FrameId::from_label("frame:main");
    let mut clock = HlcClock::new(2);

    let batch1: Vec<Assertion> = (0..10u128).map(|i| make_assertion(i, &mut clock)).collect();
    let batch2: Vec<Assertion> = (10..15u128)
        .map(|i| make_assertion(i, &mut clock))
        .collect();

    {
        let vfs = OsVfs::open(&dir).unwrap();
        let (mut store, _) = StorageManager::open_or_create(vfs, db_id).unwrap();
        store.commit_assertions(main, &batch1).unwrap();
        store.seal_segment(&batch1, Vec::new()).unwrap();
        store.commit_assertions(main, &batch2).unwrap();
    }

    {
        let vfs = OsVfs::open(&dir).unwrap();
        let (_store, rec) = StorageManager::open_or_create(vfs, db_id).unwrap();
        assert_eq!(rec.segments.len(), 1);
        assert_eq!(rec.segments[0].assertions, batch1);
        assert_eq!(rec.replayed_batches.len(), 1);
        assert_eq!(rec.replayed_batches[0].assertions, batch2);
        assert_eq!(rec.wal_truncated_bytes, 0);
    }

    let _ = std::fs::remove_dir_all(&dir);
}
