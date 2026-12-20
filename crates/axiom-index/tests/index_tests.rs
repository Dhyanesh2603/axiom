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

#[test]
fn hnsw_achieves_high_recall_and_respects_frame_visibility() {
    use axiom_core::CanonicalF32;
    use axiom_index::{DistanceMetric, VectorIndex};
    use std::collections::BTreeSet;

    fn next_f32(state: &mut u64) -> f32 {
        *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        ((z >> 40) as f32 / ((1u32 << 24) as f32)) * 2.0 - 1.0
    }

    let k_doc = kind("doc:emb");
    let r_subj = role("subject");
    let r_vec = role("vec");
    let actor = id("actor:hnsw");
    let mut clock = HlcClock::new(1);
    let mut idx = VectorIndex::new();
    let mut state = 0xDEAD_BEEF_1234_5678u64;
    let dim = 32usize;
    let n = 1000usize;

    let mut all_vecs: Vec<(AssertionId, Vec<f32>)> = Vec::with_capacity(n);
    for i in 0..n {
        let mut v = Vec::with_capacity(dim);
        for _ in 0..dim {
            v.push(next_f32(&mut state));
        }
        let a_id = aid(&format!("vec:{i}"));
        let raw_atom = Atom::Lit(literal_vec(&v));
        let assertion = Assertion::builder(
            a_id,
            k_doc,
            AssertionOp::Assert,
            clock.tick(i as u64),
            actor,
        )
        .bind(r_subj, Atom::reference(id(&format!("doc:{i}"))))
        .bind(r_vec, raw_atom)
        .build()
        .unwrap();
        idx.insert(&assertion, r_subj);
        all_vecs.push((a_id, v));
    }

    fn literal_vec(v: &[f32]) -> axiom_core::Literal {
        axiom_core::Literal::VecF32(v.iter().map(|&x| CanonicalF32::new(x)).collect())
    }

    assert_eq!(idx.len(), n);
    assert!(idx.max_level(k_doc, r_vec, dim).unwrap_or(0) >= 1);

    // Measure average recall@10 across 25 random queries against exact brute-force Cosine top-10.
    let queries = 25usize;
    let top_k = 10usize;
    let mut hits = 0usize;
    for _ in 0..queries {
        let q: Vec<f32> = (0..dim).map(|_| next_f32(&mut state)).collect();
        let q_norm: f64 = q
            .iter()
            .map(|&x| f64::from(x) * f64::from(x))
            .sum::<f64>()
            .sqrt();
        let mut exact: Vec<(AssertionId, f64)> = all_vecs
            .iter()
            .map(|(a_id, v)| {
                let dot: f64 = v
                    .iter()
                    .zip(&q)
                    .map(|(&a, &b)| f64::from(a) * f64::from(b))
                    .sum();
                let vn: f64 = v
                    .iter()
                    .map(|&x| f64::from(x) * f64::from(x))
                    .sum::<f64>()
                    .sqrt();
                (*a_id, dot / (vn * q_norm))
            })
            .collect();
        exact.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let exact_set: BTreeSet<AssertionId> =
            exact.iter().take(top_k).map(|(id, _)| *id).collect();

        let ann = idx.search_filtered(k_doc, r_vec, &q, top_k, DistanceMetric::Cosine, |_| true);
        assert_eq!(ann.len(), top_k);
        hits += ann
            .iter()
            .filter(|(id, _, _)| exact_set.contains(id))
            .count();
    }
    let recall = hits as f64 / (queries * top_k) as f64;
    assert!(
        recall >= 0.95,
        "expected HNSW recall@10 >= 0.95 on 1000x32d, got {recall:.4}"
    );

    // Filtered Frame visibility: hide 99% of vectors (keep only every 100th -> 10 vectors).
    let q = all_vecs[0].1.clone();
    let visible: BTreeSet<AssertionId> = (0..n).step_by(100).map(|i| all_vecs[i].0).collect();
    let filtered = idx.search_filtered(k_doc, r_vec, &q, 5, DistanceMetric::Cosine, |id| {
        visible.contains(&id)
    });
    assert_eq!(filtered.len(), 5);
    assert_eq!(filtered[0].0, all_vecs[0].0);
    assert!(filtered.iter().all(|(id, _, _)| visible.contains(id)));
}
