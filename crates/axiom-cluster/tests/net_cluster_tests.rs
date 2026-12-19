use std::net::SocketAddr;

use axiom_cluster::{ShardedClusterClient, sync_frame_over_tcp};
use axiom_concurrency::ConcurrentAxiom;
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, PolicyId, ResolutionPolicy, RoleId,
};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_net::AxiomServer;
use axiom_storage::MemVfs;

#[test]
fn tcp_merkle_sync_converges_diverged_lww_replicas() {
    let db_id = Identity::from_label("db:tcp-sync-test");
    let k = KindId::from_label("profile:name");
    let r_subj = RoleId::from_label("subject");
    let r_val = RoleId::from_label("value");
    let policy = PolicyId::from_label("policy:lww-sync");

    let mut src_eng =
        AxiomEngine::open(MemVfs::new(), EngineConfig::new(db_id).with_node_id(1)).unwrap();
    let main = src_eng.main_frame();
    src_eng.define_policy(policy, ResolutionPolicy::LastWriteWins);
    src_eng.set_frame_policy(main, policy).unwrap();

    let mut dst_eng =
        AxiomEngine::open(MemVfs::new(), EngineConfig::new(db_id).with_node_id(2)).unwrap();
    dst_eng.define_policy(policy, ResolutionPolicy::LastWriteWins);
    dst_eng.set_frame_policy(main, policy).unwrap();

    // Shared base assertion on both nodes.
    let e = Identity::from_label("user:1");
    let base_ts = src_eng.clock().tick(10);
    let base = Assertion::builder(
        AssertionId::from_label("base"),
        k,
        AssertionOp::Assert,
        base_ts,
        Identity::from_label("actor:init"),
    )
    .bind(r_subj, Atom::reference(e))
    .bind(r_val, Atom::utf8("v0"))
    .build()
    .unwrap();
    src_eng.append(main, base.clone()).unwrap();
    dst_eng.append(main, base.clone()).unwrap();

    // Diverged concurrent updates on src (newer ts=50) and dst (older ts=20).
    let dst_ts = dst_eng.clock().tick(20);
    let dst_upd = Assertion::builder(
        AssertionId::from_label("dst-v1"),
        k,
        AssertionOp::Assert,
        dst_ts,
        Identity::from_label("actor:dst"),
    )
    .bind(r_subj, Atom::reference(e))
    .bind(r_val, Atom::utf8("from-dst"))
    .supersede(base.aid)
    .build()
    .unwrap();
    dst_eng.append(main, dst_upd).unwrap();

    let src_ts = src_eng.clock().tick(50);
    let src_upd = Assertion::builder(
        AssertionId::from_label("src-v1"),
        k,
        AssertionOp::Assert,
        src_ts,
        Identity::from_label("actor:src"),
    )
    .bind(r_subj, Atom::reference(e))
    .bind(r_val, Atom::utf8("from-src"))
    .supersede(base.aid)
    .build()
    .unwrap();
    src_eng.append(main, src_upd).unwrap();

    let mut server =
        AxiomServer::bind("127.0.0.1:0", ConcurrentAxiom::from_engine(src_eng)).unwrap();

    let report = sync_frame_over_tcp(&mut dst_eng, server.local_addr(), main).unwrap();
    assert!(report.differing_buckets >= 1);
    assert_eq!(report.transferred_assertions, 1);

    let doc = dst_eng.project_document(main, e).unwrap();
    assert_eq!(doc.fields.len(), 1);
    assert!(
        doc.fields
            .values()
            .next()
            .unwrap()
            .contains(&Atom::utf8("from-src"))
    );

    // Re-syncing converges with zero transfers.
    let noop = sync_frame_over_tcp(&mut dst_eng, server.local_addr(), main).unwrap();
    assert_eq!(noop.transferred_assertions, 0);
    server.shutdown();
}

#[test]
fn sharded_cluster_client_routes_and_queries_all_shards() {
    let mut servers = Vec::new();
    let mut addrs: Vec<SocketAddr> = Vec::new();
    let main = axiom_core::FrameId::from_label("frame:main");

    for shard_id in 0..3u32 {
        let eng = AxiomEngine::open(
            MemVfs::new(),
            EngineConfig::new(Identity::from_label(&format!("db:shard-{shard_id}")))
                .with_node_id(shard_id + 1),
        )
        .unwrap();
        let srv = AxiomServer::bind("127.0.0.1:0", ConcurrentAxiom::from_engine(eng)).unwrap();
        addrs.push(srv.local_addr());
        servers.push(srv);
    }

    let client = ShardedClusterClient::new(addrs);
    assert_eq!(client.shard_count(), 3);

    for i in 0..12u64 {
        let entity = Identity::from_label(&format!("doc:{i}"));
        let ts = axiom_core::HlcTimestamp::new(100 + i, 0, 1);
        let a = Assertion::builder(
            AssertionId::from_label(&format!("a:{i}")),
            KindId::from_label("attr:title"),
            AssertionOp::Assert,
            ts,
            Identity::from_label("actor:cluster"),
        )
        .bind(RoleId::from_label("subject"), Atom::reference(entity))
        .bind(
            RoleId::from_label("value"),
            Atom::utf8(format!("title-{i}")),
        )
        .build()
        .unwrap();
        client.append_for_identity(entity, main, &[a]).unwrap();
    }

    let replies = client
        .query_all_shards(
            r#"FIND COUNT(?s) IN "main" WHERE (kind: "attr:title", subject: ?s, value: ?v)"#,
        )
        .unwrap();
    assert_eq!(replies.len(), 3);
    let mut total = 0u64;
    for reply in replies {
        let num_line = reply.lines().nth(1).unwrap();
        let start = num_line.find("UInt64(").unwrap() + 7;
        let end = num_line[start..].find(')').unwrap() + start;
        total += num_line[start..end].parse::<u64>().unwrap();
    }
    assert_eq!(total, 12);

    for mut srv in servers {
        srv.shutdown();
    }
}
