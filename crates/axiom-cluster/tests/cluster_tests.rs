use axiom_cluster::{CausalMerkleDigest, ClusterMesh, ReplicaNode, ShardRouter, sync_frames};
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, LatticeOp, PolicyId,
    ResolutionPolicy, RoleId,
};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::MemVfs;

fn id(label: &str) -> Identity {
    Identity::from_label(label)
}
fn aid(label: &str) -> AssertionId {
    AssertionId::from_label(label)
}
fn kind(label: &str) -> KindId {
    KindId::from_label(label)
}
fn role(label: &str) -> RoleId {
    RoleId::from_label(label)
}

fn make_replica(
    node_id: u32,
    p_id: PolicyId,
    k_lww: KindId,
    k_lat: KindId,
    k_coex: KindId,
) -> ReplicaNode<MemVfs> {
    let cfg = EngineConfig::new(id("db:cluster-test")).with_node_id(node_id);
    let mut eng = AxiomEngine::open(MemVfs::new(), cfg).unwrap();
    let main = eng.main_frame();
    eng.define_policy(p_id, ResolutionPolicy::Strict);
    eng.set_kind_policy(p_id, k_lww, ResolutionPolicy::LastWriteWins);
    eng.set_kind_policy(p_id, k_lat, ResolutionPolicy::Lattice(LatticeOp::MaxInt));
    eng.set_kind_policy(p_id, k_coex, ResolutionPolicy::Coexist);
    eng.set_frame_policy(main, p_id).unwrap();
    ReplicaNode::new(node_id, eng)
}

#[test]
fn merkle_anti_entropy_transfers_only_missing_causal_delta() {
    let p_id = PolicyId::from_label("p:repl");
    let k_lww = kind("doc:title");
    let k_lat = kind("doc:score");
    let k_coex = kind("doc:tag");
    let r_sub = role("subject");
    let r_val = role("value");

    let mut r0 = make_replica(0, p_id, k_lww, k_lat, k_coex);
    let mut r1 = make_replica(1, p_id, k_lww, k_lat, k_coex);
    let main = r0.engine.main_frame();

    // Write 20 shared assertions on r0 and sync to r1.
    for i in 0..20u128 {
        let ts = r0.engine.clock().tick(10 + i as u64);
        r0.engine
            .append(
                main,
                Assertion::builder(
                    AssertionId::from_u128(100 + i),
                    k_lww,
                    AssertionOp::Assert,
                    ts,
                    id("a0"),
                )
                .bind(r_sub, Atom::reference(Identity::from_u128(1000 + i)))
                .bind(r_val, Atom::utf8(format!("doc-{i}")))
                .build()
                .unwrap(),
            )
            .unwrap();
    }
    let first = sync_frames(&mut r1, &r0, main).unwrap();
    assert_eq!(first.transferred_assertions, 20);
    assert_eq!(
        CausalMerkleDigest::from_frame(&r0.engine, main)
            .unwrap()
            .root_digest,
        CausalMerkleDigest::from_frame(&r1.engine, main)
            .unwrap()
            .root_digest
    );

    // No-op sync transfers 0 assertions.
    let noop = sync_frames(&mut r1, &r0, main).unwrap();
    assert_eq!(noop.transferred_assertions, 0);
    assert_eq!(noop.differing_buckets, 0);

    // Append exactly 1 new assertion on r0; sync transfers ONLY 1 assertion!
    let ts_new = r0.engine.clock().tick(200);
    r0.engine
        .append(
            main,
            Assertion::builder(
                aid("delta-only"),
                k_lww,
                AssertionOp::Assert,
                ts_new,
                id("a0"),
            )
            .bind(r_sub, Atom::reference(id("E:delta")))
            .bind(r_val, Atom::utf8("single-delta"))
            .build()
            .unwrap(),
        )
        .unwrap();
    let delta_sync = sync_frames(&mut r1, &r0, main).unwrap();
    assert_eq!(delta_sync.transferred_assertions, 1);
    assert!(r1.engine.is_active(main, aid("delta-only")).unwrap());
}

#[test]
fn jepsen_partition_heal_converges_identically_under_lww_coexist_and_lattice() {
    let p_id = PolicyId::from_label("p:jepsen");
    let k_lww = kind("cfg:owner");
    let k_lat = kind("cfg:version");
    let k_coex = kind("cfg:note");
    let r_sub = role("subject");
    let r_val = role("value");
    let entity = id("Service#1");

    let mut mesh = ClusterMesh::new(vec![
        make_replica(0, p_id, k_lww, k_lat, k_coex),
        make_replica(1, p_id, k_lww, k_lat, k_coex),
        make_replica(2, p_id, k_lww, k_lat, k_coex),
    ]);
    let main = mesh.nodes[0].engine.main_frame();

    // Common base state synced across all 3 replicas.
    for (a_name, k, val, t) in [
        ("base-lww", k_lww, Atom::utf8("init"), 10u64),
        ("base-lat", k_lat, Atom::int64(1), 11u64),
    ] {
        let ts = mesh.nodes[0].engine.clock().tick(t);
        mesh.nodes[0]
            .engine
            .append(
                main,
                Assertion::builder(aid(a_name), k, AssertionOp::Assert, ts, id("init"))
                    .bind(r_sub, Atom::reference(entity))
                    .bind(r_val, val)
                    .build()
                    .unwrap(),
            )
            .unwrap();
    }
    mesh.sync_all(main).unwrap();

    // Partition replica 2 from replicas 0 and 1!
    mesh.partition(0, 2);
    mesh.partition(1, 2);

    // Divergent writes on side A (node 0) and isolated side B (node 2).
    let ts_a1 = mesh.nodes[0].engine.clock().tick(50);
    mesh.nodes[0]
        .engine
        .append(
            main,
            Assertion::builder(aid("a-lww"), k_lww, AssertionOp::Assert, ts_a1, id("n0"))
                .bind(r_sub, Atom::reference(entity))
                .bind(r_val, Atom::utf8("side-a"))
                .supersede(aid("base-lww"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let ts_a2 = mesh.nodes[0].engine.clock().tick(51);
    mesh.nodes[0]
        .engine
        .append(
            main,
            Assertion::builder(aid("a-lat"), k_lat, AssertionOp::Assert, ts_a2, id("n0"))
                .bind(r_sub, Atom::reference(entity))
                .bind(r_val, Atom::int64(10))
                .supersede(aid("base-lat"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let ts_a3 = mesh.nodes[0].engine.clock().tick(52);
    mesh.nodes[0]
        .engine
        .append(
            main,
            Assertion::builder(aid("a-note"), k_coex, AssertionOp::Assert, ts_a3, id("n0"))
                .bind(r_sub, Atom::reference(entity))
                .bind(r_val, Atom::utf8("note-a"))
                .build()
                .unwrap(),
        )
        .unwrap();

    let ts_b1 = mesh.nodes[2].engine.clock().tick(90); // higher HLC -> LWW winner!
    mesh.nodes[2]
        .engine
        .append(
            main,
            Assertion::builder(aid("b-lww"), k_lww, AssertionOp::Assert, ts_b1, id("n2"))
                .bind(r_sub, Atom::reference(entity))
                .bind(r_val, Atom::utf8("side-b-wins"))
                .supersede(aid("base-lww"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let ts_b2 = mesh.nodes[2].engine.clock().tick(91);
    mesh.nodes[2]
        .engine
        .append(
            main,
            Assertion::builder(aid("b-lat"), k_lat, AssertionOp::Assert, ts_b2, id("n2"))
                .bind(r_sub, Atom::reference(entity))
                .bind(r_val, Atom::int64(7))
                .supersede(aid("base-lat"))
                .build()
                .unwrap(),
        )
        .unwrap();
    let ts_b3 = mesh.nodes[2].engine.clock().tick(92);
    mesh.nodes[2]
        .engine
        .append(
            main,
            Assertion::builder(aid("b-note"), k_coex, AssertionOp::Assert, ts_b3, id("n2"))
                .bind(r_sub, Atom::reference(entity))
                .bind(r_val, Atom::utf8("note-b"))
                .build()
                .unwrap(),
        )
        .unwrap();

    // Sync while partitioned: replica 1 gets side-A, replica 2 stays isolated!
    mesh.sync_all(main).unwrap();
    assert!(!mesh.nodes[1].engine.is_active(main, aid("b-note")).unwrap());
    assert!(!mesh.nodes[2].engine.is_active(main, aid("a-note")).unwrap());

    // Heal network and converge all 3 replicas!
    mesh.heal_all();
    mesh.sync_all(main).unwrap();

    for node in &mesh.nodes {
        assert!(node.engine.verify_all_axioms().is_ok());
        let doc = node.engine.project_document(main, entity).unwrap();
        assert_eq!(
            doc.fields.get(&(k_lww, r_val)).unwrap(),
            &vec![Atom::utf8("side-b-wins")]
        );
        assert_eq!(
            doc.fields.get(&(k_lat, r_val)).unwrap(),
            &vec![Atom::int64(10)]
        );
        let notes = doc.fields.get(&(k_coex, r_val)).unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes.contains(&Atom::utf8("note-a")));
        assert!(notes.contains(&Atom::utf8("note-b")));
    }
}

#[test]
fn shard_router_balances_identities_deterministically_across_shards() {
    let router = ShardRouter::new(8);
    let mut counts = [0usize; 8];
    for i in 0..10_000u128 {
        let e = Identity::from_label(&format!("ent:{i}"));
        let s1 = router.shard_for_identity(e);
        let s2 = router.shard_for_identity(e);
        assert_eq!(s1, s2);
        counts[s1.0 as usize] += 1;
    }
    let expected = 10_000.0 / 8.0;
    for c in counts {
        let ratio = (c as f64 - expected).abs() / expected;
        assert!(
            ratio < 0.15,
            "skewed shard count {c} vs expected {expected}"
        );
    }
}
