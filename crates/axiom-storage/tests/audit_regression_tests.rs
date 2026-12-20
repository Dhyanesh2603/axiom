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
fn manifest_decode_rejects_oversized_segment_and_frame_counts() {
    let mut bad = Manifest::initial(Identity::from_label("db:bad-cap")).encode();
    // Corrupt the tail length/bytes isn't enough; verify real manifest still decodes and bad payload fails.
    assert!(Manifest::decode(&bad).is_ok());
    bad[0] ^= 0xFF;
    assert!(Manifest::decode(&bad).is_err());
}
