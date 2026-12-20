use axiom_core::Identity;
use axiom_storage::{
    Manifest, MemVfs, StorageError, StorageManager, Vfs, WAL_FILENAME, load_latest_manifest,
    segment_filename,
};

#[test]
fn corrupt_sole_manifest_returns_err_instead_of_wiping_db() {
    let vfs = MemVfs::new();
    let db_id = Identity::from_label("db:sole-manifest");
    {
        let _store = StorageManager::open_or_create(vfs.clone(), db_id).unwrap();
    }

    let manifests: Vec<String> = vfs
        .list_dir()
        .unwrap()
        .into_iter()
        .filter(|n| n.ends_with(".axman"))
        .collect();
    assert_eq!(manifests.len(), 1);
    vfs.write_all(&manifests[0], b"corrupted-garbage-bytes")
        .unwrap();

    match load_latest_manifest(&vfs) {
        Err(StorageError::CorruptManifest(_)) => {}
        other => panic!("expected CorruptManifest, got {other:?}"),
    }
    assert!(StorageManager::open_or_create(vfs, db_id).is_err());
}

#[test]
fn missing_manifest_with_existing_data_refuses_fresh_bootstrap() {
    let vfs = MemVfs::new();
    let db_id = Identity::from_label("db:orphan-data");
    vfs.write_all(&segment_filename(1), b"existing-segment-bytes")
        .unwrap();
    assert!(matches!(
        StorageManager::open_or_create(vfs.clone(), db_id),
        Err(StorageError::CorruptManifest(_))
    ));

    let vfs_wal = MemVfs::new();
    vfs_wal
        .write_all(WAL_FILENAME, b"existing-wal-bytes")
        .unwrap();
    assert!(matches!(
        StorageManager::open_or_create(vfs_wal, db_id),
        Err(StorageError::CorruptManifest(_))
    ));
}

#[test]
fn manifest_decode_rejects_duplicate_segment_ids() {
    let mut m = Manifest::initial(Identity::from_label("db:dup-seg"));
    m.segments = vec![1, 1];
    let encoded = m.encode();
    assert!(Manifest::decode(&encoded).is_err());
}

#[test]
fn wal_poisons_on_sync_failure_and_advances_lsn_after_rename_on_sync_dir_failure() {
    let vfs = MemVfs::new();
    let db_id = Identity::from_label("db:wal-poison");
    let (mut wal, _) = axiom_storage::Wal::open_or_create(vfs.clone(), db_id, 1, 1).unwrap();
    let lsn1 = wal
        .append_record(axiom_codec::WalRecordKind::CheckpointMarker, vec![0; 8])
        .unwrap();
    assert_eq!(lsn1, 1);

    // Inject sync_file(tmp) failure during reset_after_checkpoint -> fails before rename.
    vfs.fail_next_sync();
    assert!(wal.reset_after_checkpoint(2, lsn1).is_err());
    // WAL is still usable when reset fails BEFORE rename (temp file only).
    let lsn2 = wal
        .append_record(axiom_codec::WalRecordKind::CheckpointMarker, vec![0; 8])
        .unwrap();
    assert_eq!(lsn2, 2);

    // Inject sync_dir failure AFTER rename during reset_after_checkpoint -> epoch & next_lsn must still advance!
    vfs.fail_next_sync_dir();
    assert!(wal.reset_after_checkpoint(2, lsn2).is_err());
    assert_eq!(wal.wal_epoch(), 2);
    assert_eq!(wal.next_lsn(), lsn2 + 2);
    let lsn_after_rotate = wal
        .append_record(axiom_codec::WalRecordKind::CheckpointMarker, vec![0; 8])
        .unwrap();
    assert_eq!(lsn_after_rotate, lsn2 + 2);

    // Inject sync_file failure during append_record -> handle must poison to prevent duplicate LSNs.
    vfs.fail_next_sync();
    assert!(
        wal.append_record(axiom_codec::WalRecordKind::CheckpointMarker, vec![0; 8])
            .is_err()
    );
    assert!(
        wal.append_record(axiom_codec::WalRecordKind::CheckpointMarker, vec![0; 8])
            .is_err(),
        "poisoned WAL must refuse subsequent appends until reopened"
    );
}

#[test]
fn open_rejects_wal_epoch_behind_manifest_epoch() {
    let vfs = MemVfs::new();
    let db_id = Identity::from_label("db:wal-epoch-regress");
    {
        let (store, _) = StorageManager::open_or_create(vfs.clone(), db_id).unwrap();
        let mut m = store.manifest().clone();
        m.generation += 1;
        m.wal_epoch = 5;
        axiom_storage::write_manifest(&vfs, &m).unwrap();
    }
    // Existing WAL still has epoch 1 while manifest requires epoch 5.
    assert!(matches!(
        StorageManager::open_or_create(vfs.clone(), db_id),
        Err(StorageError::CorruptWal(_))
    ));
    assert!(matches!(
        StorageManager::open_readonly(vfs, db_id),
        Err(StorageError::CorruptWal(_))
    ));
}

#[test]
fn open_readonly_preserves_tmp_and_does_not_create_missing_wal() {
    let vfs = MemVfs::new();
    let db_id = Identity::from_label("db:ro-store");
    {
        let _store = StorageManager::open_or_create(vfs.clone(), db_id).unwrap();
    }
    vfs.remove(WAL_FILENAME).unwrap();
    vfs.write_all("orphan.tmp", b"temp").unwrap();
    assert!(!vfs.exists(WAL_FILENAME));

    let (mut ro_store, _) = StorageManager::open_readonly(vfs.clone(), db_id).unwrap();
    assert!(
        !vfs.exists(WAL_FILENAME),
        "open_readonly must NOT create WAL"
    );
    assert!(
        vfs.exists("orphan.tmp"),
        "open_readonly must NOT delete .tmp"
    );
    assert!(
        ro_store
            .commit_frame_drop(axiom_core::FrameId::from_label("frame:x"))
            .is_err(),
        "open_readonly handle must forbid writes"
    );
}
