use axiom_cluster::{ReplicaNode, sync_frame_over_tcp, sync_frames};
use axiom_concurrency::ConcurrentAxiom;
use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, FrameId, Identity, KindId, RoleId};
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_net::AxiomServer;
use axiom_storage::MemVfs;

#[test]
fn replica_sync_handles_assertions_already_present_in_another_local_frame() {
    let k = KindId::from_label("note");
    let r_sub = RoleId::from_label("subject");
    let r_val = RoleId::from_label("val");
    let actor = Identity::from_label("actor:sync");

    let mut src_eng = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:rep-src")),
    )
    .unwrap();
    let mut dst_eng = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:rep-dst")),
    )
    .unwrap();

    let main = src_eng.main_frame();
    let t1 = src_eng.clock().tick(10);
    let shared_a = Assertion::builder(
        AssertionId::from_label("shared-cross-frame"),
        k,
        AssertionOp::Assert,
        t1,
        actor,
    )
    .bind(r_sub, Atom::utf8("doc1"))
    .bind(r_val, Atom::utf8("hello"))
    .build()
    .unwrap();
    let t2 = src_eng.clock().tick(11);
    let followup_a = Assertion::builder(
        AssertionId::from_label("followup-after-shared"),
        k,
        AssertionOp::Assert,
        t2,
        actor,
    )
    .bind(r_sub, Atom::utf8("doc1"))
    .bind(r_val, Atom::utf8("world"))
    .supersedes([AssertionId::from_label("shared-cross-frame")])
    .causes([AssertionId::from_label("shared-cross-frame")])
    .build()
    .unwrap();

    // Put both on src main.
    src_eng.append(main, shared_a.clone()).unwrap();
    src_eng.append(main, followup_a).unwrap();

    // Put `shared_a` on dst in a DIFFERENT branch (`frame:side`), NOT on `main`.
    let side = FrameId::from_label("frame:side");
    dst_eng.fork(main, side).unwrap();
    dst_eng.append(side, shared_a).unwrap();

    // In-memory sync_frames must inherit `shared_a` from `side` without DuplicateAssertion!
    let mut dst = ReplicaNode::new(2, dst_eng);
    let src = ReplicaNode::new(1, src_eng);
    let report = sync_frames(&mut dst, &src, main).unwrap();
    assert_eq!(report.transferred_assertions, 1);
    assert!(
        dst.engine
            .get_assertion(AssertionId::from_label("followup-after-shared"))
            .is_some()
    );

    // TCP sync_frame_over_tcp must also succeed identically!
    let mut tcp_dst = AxiomEngine::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:rep-tcp-dst")),
    )
    .unwrap();
    tcp_dst.fork(main, side).unwrap();
    let shared_clone = src
        .engine
        .get_assertion(AssertionId::from_label("shared-cross-frame"))
        .unwrap()
        .clone();
    tcp_dst.append(side, shared_clone).unwrap();

    let mut srv =
        AxiomServer::bind("127.0.0.1:0", ConcurrentAxiom::from_engine(src.engine)).unwrap();
    let tcp_report = sync_frame_over_tcp(&mut tcp_dst, srv.local_addr(), main).unwrap();
    assert_eq!(tcp_report.transferred_assertions, 1);
    assert!(
        tcp_dst
            .get_assertion(AssertionId::from_label("followup-after-shared"))
            .is_some()
    );
    srv.shutdown();
}
