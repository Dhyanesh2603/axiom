use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, HlcClock, Identity, KindId, RoleId,
    SlotKeySpec, SlotSchemaRegistry,
};
use axiom_index::MultiAxisIndex;
use axiom_storage::{MemVfs, StorageManager};

fn role(s: &str) -> RoleId {
    RoleId::from_label(s)
}
fn kind(s: &str) -> KindId {
    KindId::from_label(s)
}
fn aid(s: &str) -> AssertionId {
    AssertionId::from_label(s)
}
fn id(s: &str) -> Identity {
    Identity::from_label(s)
}

fn build_fixture() -> (SlotSchemaRegistry, Vec<Assertion>, Vec<Assertion>) {
    let mut registry = SlotSchemaRegistry::default();
    let r_subject = role("subject");
    let r_value = role("value");
    let r_parent = role("parent");
    let r_child = role("child");
    let r_actor = role("actor");
    let r_target = role("target");

    let k_title = kind("attr:title");
    let k_contains = kind("rel:contains");
    let k_event = kind("audit:event");

    registry.register(k_contains, SlotKeySpec::roles([r_parent, r_child]));
    registry.register(k_event, SlotKeySpec::UniquePerAssertion);

    let mut clock = HlcClock::new(1);
    let doc = id("Doc#1");
    let folder = id("Folder#1");
    let user = id("User#1");

    let seg_batch = vec![
        Assertion::builder(
            aid("a1"),
            k_title,
            AssertionOp::Assert,
            clock.tick(10),
            user,
        )
        .bind(r_subject, Atom::reference(doc))
        .bind(r_value, Atom::utf8("v1"))
        .build()
        .unwrap(),
        Assertion::builder(
            aid("a2"),
            k_contains,
            AssertionOp::Assert,
            clock.tick(11),
            user,
        )
        .bind(r_parent, Atom::reference(folder))
        .bind(r_child, Atom::reference(doc))
        .build()
        .unwrap(),
        Assertion::builder(
            aid("a3"),
            k_event,
            AssertionOp::Assert,
            clock.tick(12),
            user,
        )
        .bind(r_actor, Atom::reference(user))
        .bind(r_target, Atom::reference(doc))
        .causes([aid("a1")])
        .build()
        .unwrap(),
    ];

    let wal_batch = vec![
        Assertion::builder(
            aid("a4"),
            k_title,
            AssertionOp::Assert,
            clock.tick(13),
            user,
        )
        .bind(r_subject, Atom::reference(doc))
        .bind(r_value, Atom::utf8("v2"))
        .supersede(aid("a1"))
        .cause(aid("a3"))
        .build()
        .unwrap(),
        Assertion::builder(
            aid("a5"),
            k_contains,
            AssertionOp::Retract,
            clock.tick(14),
            user,
        )
        .bind(r_parent, Atom::reference(folder))
        .bind(r_child, Atom::reference(doc))
        .supersede(aid("a2"))
        .build()
        .unwrap(),
    ];

    (registry, seg_batch, wal_batch)
}

#[test]
fn live_index_matches_rebuilt_from_segments_and_wal_exactly() {
    let (registry, seg_batch, wal_batch) = build_fixture();
    let vfs = MemVfs::new();
    let db_id = id("db:index-rebuild");
    let main = FrameId::from_label("frame:main");

    let mut live_index = MultiAxisIndex::new();
    let (mut store, _) = StorageManager::open_or_create(vfs.clone(), db_id).unwrap();

    store.commit_assertions(main, &seg_batch).unwrap();
    for a in &seg_batch {
        assert!(live_index.insert(a, &registry));
    }
    // Re-inserting an already-indexed assertion is a safe no-op.
    assert!(!live_index.insert(&seg_batch[0], &registry));

    store.seal_segment(&seg_batch, Vec::new()).unwrap();

    store.commit_assertions(main, &wal_batch).unwrap();
    for a in &wal_batch {
        assert!(live_index.insert(a, &registry));
    }

    drop(store);
    let (_reopened, recovered) = StorageManager::open_or_create(vfs, db_id).unwrap();
    let rebuilt_index = MultiAxisIndex::rebuild_from_recovered(&recovered, &registry);

    assert_eq!(live_index, rebuilt_index);
    assert_eq!(rebuilt_index.len(), 5);
}

#[test]
fn identity_and_incidence_queries_exact() {
    let (registry, seg_batch, wal_batch) = build_fixture();
    let index = MultiAxisIndex::rebuild_from_assertions(
        seg_batch.iter().chain(wal_batch.iter()),
        &registry,
    );

    let doc = id("Doc#1");
    let folder = id("Folder#1");
    let doc_hits = index.identity.lookup(doc).unwrap();
    assert_eq!(doc_hits.len(), 5);

    let folder_hits = index.identity.lookup(folder).unwrap();
    assert_eq!(folder_hits.len(), 2);
    assert!(folder_hits.contains(&aid("a2")));
    assert!(folder_hits.contains(&aid("a5")));

    let by_role = index
        .incidence
        .lookup_role_atom(role("parent"), &Atom::reference(folder))
        .unwrap();
    assert_eq!(by_role.len(), 2);

    let by_kind_role = index
        .incidence
        .lookup_kind_role_atom(kind("attr:title"), role("value"), &Atom::utf8("v2"))
        .unwrap();
    assert_eq!(by_kind_role.len(), 1);
    assert!(by_kind_role.contains(&aid("a4")));
}

#[test]
fn causal_dag_supersession_lineage_and_impact() {
    let (registry, seg_batch, wal_batch) = build_fixture();
    let index = MultiAxisIndex::rebuild_from_assertions(
        seg_batch.iter().chain(wal_batch.iter()),
        &registry,
    );

    let early_closure = index.causal.closure_from([aid("a1"), aid("a2"), aid("a3")]);
    assert!(!index.causal.is_superseded_in(aid("a1"), &early_closure));
    assert_eq!(
        index.causal.frontier_of(&early_closure).tips().len(),
        2 // a2 and a3 (a1 is referenced by a3.causes)
    );

    let full_closure = index.causal.closure_from([aid("a4"), aid("a5")]);
    assert!(index.causal.is_superseded_in(aid("a1"), &full_closure));
    assert!(index.causal.is_superseded_in(aid("a2"), &full_closure));
    assert!(!index.causal.is_superseded_in(aid("a4"), &full_closure));

    // Backward lineage along `causes` only.
    assert_eq!(
        index.causal.trace_causes(aid("a4"), &full_closure),
        vec![aid("a4"), aid("a3"), aid("a1")]
    );
    // Forward causal impact along `caused_by`.
    assert_eq!(
        index.causal.trace_effects(aid("a1"), &full_closure),
        vec![aid("a1"), aid("a3"), aid("a4")]
    );
}

#[test]
fn slot_key_index_isolates_keyed_vs_unique_kinds() {
    let (registry, seg_batch, wal_batch) = build_fixture();
    let index = MultiAxisIndex::rebuild_from_assertions(
        seg_batch.iter().chain(wal_batch.iter()),
        &registry,
    );

    // 2 keyed slots: (attr:title, subject=Doc#1) and (rel:contains, parent=Folder#1, child=Doc#1).
    // audit:event is UniquePerAssertion and must NOT enter SlotKeyIndex.
    assert_eq!(index.slot.len_slots(), 2);

    let title_key = registry.slot_key_for(&seg_batch[0]);
    let title_candidates = index.slot.candidates_for(&title_key).unwrap();
    assert_eq!(title_candidates.len(), 2);
    assert!(title_candidates.contains(&aid("a1")));
    assert!(title_candidates.contains(&aid("a4")));

    let event_key = registry.slot_key_for(&seg_batch[2]);
    assert!(index.slot.candidates_for(&event_key).is_none());
}
