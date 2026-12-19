use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, RoleId};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::MemVfs;

#[test]
fn compact_merges_multiple_segments_and_preserves_data_on_reopen() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(Identity::from_label("compact-test"));
    let k_note = KindId::from_label("doc:note");
    let r_subj = RoleId::from_label("subject");
    let r_title = RoleId::from_label("title");
    let actor = Identity::from_label("actor:ops");
    let main;

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        main = engine.main_frame();

        for seg in 0..4u64 {
            for i in 0..25u64 {
                let idx = seg * 25 + i;
                let ts = engine.clock().tick(10 + idx);
                let a = Assertion::builder(
                    AssertionId::from_label(&format!("note:{idx}")),
                    k_note,
                    AssertionOp::Assert,
                    ts,
                    actor,
                )
                .bind(
                    r_subj,
                    Atom::reference(Identity::from_label(&format!("e:{idx}"))),
                )
                .bind(
                    r_title,
                    Atom::utf8(format!("Document title #{idx:04} shared-prefix")),
                )
                .build()
                .unwrap();
                engine.append(main, a).unwrap();
            }
            engine.seal_segment().unwrap();
        }
        assert_eq!(engine.storage().manifest().segments.len(), 4);

        let report = engine.compact_segments().unwrap();
        assert_eq!(report.segments_before, 4);
        assert_eq!(report.segments_after, 1);
        assert_eq!(report.assertions_retained, 100);
        assert!(report.bytes_after < report.bytes_before);
        assert_eq!(engine.storage().manifest().segments.len(), 1);

        // Second compaction is a clean no-op.
        let noop = engine.compact_segments().unwrap();
        assert_eq!(noop.segments_before, 1);
        assert_eq!(noop.segments_after, 1);
    }

    let engine = AxiomEngine::open(vfs, cfg).unwrap();
    assert_eq!(engine.storage().manifest().segments.len(), 1);
    for idx in 0..100u64 {
        let doc = engine
            .project_document(main, Identity::from_label(&format!("e:{idx}")))
            .unwrap();
        assert_eq!(doc.fields.len(), 1);
    }
}

#[test]
fn compact_survives_sync_fault_and_crash_recovery() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(Identity::from_label("compact-crash-test"));
    let k_item = KindId::from_label("item:val");
    let r_subj = RoleId::from_label("subject");
    let r_v = RoleId::from_label("v");
    let actor = Identity::from_label("actor:fault");
    let main;

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        main = engine.main_frame();

        for seg in 0..3u64 {
            for i in 0..10u64 {
                let idx = seg * 10 + i;
                let ts = engine.clock().tick(10 + idx);
                let a = Assertion::builder(
                    AssertionId::from_label(&format!("item:{idx}")),
                    k_item,
                    AssertionOp::Assert,
                    ts,
                    actor,
                )
                .bind(
                    r_subj,
                    Atom::reference(Identity::from_label(&format!("i:{idx}"))),
                )
                .bind(r_v, Atom::int64(idx as i64))
                .build()
                .unwrap();
                engine.append(main, a).unwrap();
            }
            engine.seal_segment().unwrap();
        }
        assert_eq!(engine.storage().manifest().segments.len(), 3);

        // Inject a sync fault during compaction, then simulate power loss.
        vfs.fail_next_sync();
        assert!(engine.compact_segments().is_err());
        vfs.simulate_crash();
    }

    // Reopening recovers the intact pre-compaction segments with zero data loss.
    let engine = AxiomEngine::open(vfs, cfg).unwrap();
    assert_eq!(engine.storage().manifest().segments.len(), 3);
    for idx in 0..30u64 {
        let doc = engine
            .project_document(main, Identity::from_label(&format!("i:{idx}")))
            .unwrap();
        assert_eq!(doc.fields.len(), 1);
    }
}
