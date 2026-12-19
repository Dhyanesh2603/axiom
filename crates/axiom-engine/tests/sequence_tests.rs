use axiom_core::{Atom, FrameId, Identity};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::MemVfs;

fn values(elems: &[axiom_core::SequenceElem]) -> Vec<&Atom> {
    elems.iter().map(|e| &e.value).collect()
}

#[test]
fn sequence_insert_delete_tombstone_anchoring_and_reopen() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(Identity::from_label("seq-basic-test"));
    let seq_id = Identity::from_label("doc:lines");
    let actor = Identity::from_label("actor:alice");
    let main;

    {
        let mut engine = AxiomEngine::open(vfs.clone(), cfg.clone()).unwrap();
        main = engine.main_frame();

        let a = engine
            .seq_push_front(main, seq_id, Atom::utf8("A"), actor)
            .unwrap();
        let b = engine
            .seq_insert_after(main, seq_id, Some(a), Atom::utf8("B"), actor)
            .unwrap();
        let c = engine
            .seq_insert_after(main, seq_id, Some(b), Atom::utf8("C"), actor)
            .unwrap();
        let d = engine
            .seq_push_back(main, seq_id, Atom::utf8("D"), actor)
            .unwrap();
        let _ = (c, d);

        let proj = engine.project_sequence(main, seq_id).unwrap();
        assert_eq!(
            values(&proj),
            vec![
                &Atom::utf8("A"),
                &Atom::utf8("B"),
                &Atom::utf8("C"),
                &Atom::utf8("D")
            ]
        );

        // Delete middle element B; descendants C and D stay anchored after A.
        engine.seq_delete(main, b, actor).unwrap();
        let proj = engine.project_sequence(main, seq_id).unwrap();
        assert_eq!(
            values(&proj),
            vec![&Atom::utf8("A"), &Atom::utf8("C"), &Atom::utf8("D")]
        );

        // Insert E anchored directly to the tombstoned B -> lands between A and C!
        engine
            .seq_insert_after(main, seq_id, Some(b), Atom::utf8("E"), actor)
            .unwrap();
        let proj = engine.project_sequence(main, seq_id).unwrap();
        assert_eq!(
            values(&proj),
            vec![
                &Atom::utf8("A"),
                &Atom::utf8("E"),
                &Atom::utf8("C"),
                &Atom::utf8("D")
            ]
        );

        engine.seal_segment().unwrap();
    }

    let engine = AxiomEngine::open(vfs, cfg).unwrap();
    let proj = engine.project_sequence(main, seq_id).unwrap();
    assert_eq!(
        values(&proj),
        vec![
            &Atom::utf8("A"),
            &Atom::utf8("E"),
            &Atom::utf8("C"),
            &Atom::utf8("D")
        ]
    );
}

#[test]
fn sequence_concurrent_edits_converge_regardless_of_merge_order() {
    let vfs = MemVfs::new();
    let cfg = EngineConfig::new(Identity::from_label("seq-crdt-test"));
    let mut engine = AxiomEngine::open(vfs, cfg).unwrap();
    let main = engine.main_frame();
    let fork_a = FrameId::from_label("fork:a");
    let fork_b = FrameId::from_label("fork:b");
    let merge_ab = FrameId::from_label("merge:ab");
    let merge_ba = FrameId::from_label("merge:ba");
    let seq_id = Identity::from_label("doc:collab");
    let alice = Identity::from_label("actor:alice");
    let bob = Identity::from_label("actor:bob");

    let root = engine
        .seq_push_front(main, seq_id, Atom::utf8("root"), alice)
        .unwrap();
    engine.fork(main, fork_a).unwrap();
    engine.fork(main, fork_b).unwrap();

    // Concurrent insertions immediately after `root` on diverged forks.
    let a1 = engine
        .seq_insert_after(fork_a, seq_id, Some(root), Atom::utf8("alice-1"), alice)
        .unwrap();
    engine
        .seq_insert_after(fork_a, seq_id, Some(a1), Atom::utf8("alice-2"), alice)
        .unwrap();
    let b1 = engine
        .seq_insert_after(fork_b, seq_id, Some(root), Atom::utf8("bob-1"), bob)
        .unwrap();
    engine
        .seq_insert_after(fork_b, seq_id, Some(b1), Atom::utf8("bob-2"), bob)
        .unwrap();

    // Merge A then B into merge_ab.
    engine.fork(fork_a, merge_ab).unwrap();
    engine.merge(merge_ab, fork_b, alice).unwrap();

    // Merge B then A into merge_ba.
    engine.fork(fork_b, merge_ba).unwrap();
    engine.merge(merge_ba, fork_a, bob).unwrap();

    let seq_ab = engine.project_sequence(merge_ab, seq_id).unwrap();
    let seq_ba = engine.project_sequence(merge_ba, seq_id).unwrap();
    assert_eq!(seq_ab, seq_ba);
    assert_eq!(seq_ab.len(), 5);
    assert_eq!(seq_ab[0].value, Atom::utf8("root"));
}
