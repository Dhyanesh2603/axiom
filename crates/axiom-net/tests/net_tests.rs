use std::io::Cursor;

use axiom_concurrency::ConcurrentAxiom;
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, Identity, KindId, RoleId, SlotKeySpec,
};
use axiom_engine::EngineConfig;
use axiom_net::{AxiomClient, AxiomServer, WireFrame, WireOp, read_wire_frame, write_wire_frame};
use axiom_storage::MemVfs;

#[test]
fn wire_frame_roundtrip_and_crc_corruption_detection() {
    let frame = WireFrame {
        stream_id: 77,
        op: WireOp::QueryAql,
        payload: b"FIND ?x WHERE (kind: \"k\", subject: ?x)".to_vec(),
    };
    let mut buf = Vec::new();
    write_wire_frame(&mut buf, &frame).unwrap();
    let decoded = read_wire_frame(&mut Cursor::new(&buf)).unwrap();
    assert_eq!(decoded, frame);

    let mut bad = buf;
    let mid = bad.len() / 2;
    bad[mid] ^= 0x01;
    assert!(read_wire_frame(&mut Cursor::new(&bad)).is_err());
}

#[test]
fn tcp_server_client_append_query_fork_diff_profile_and_live_view_subscription() {
    let db = ConcurrentAxiom::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:net")),
    )
    .unwrap();
    let main = db.main_frame();
    let k_edge = KindId::from_label("rel:edge");
    let r_parent = RoleId::from_label("parent");
    let r_child = RoleId::from_label("child");
    let actor = Identity::from_label("actor:net");

    db.write(|eng| {
        eng.register_slot_key(k_edge, SlotKeySpec::roles([r_parent, r_child]));
    });

    let mut server = AxiomServer::bind("127.0.0.1:0", db).unwrap();
    let addr = server.local_addr();

    let mut c1 = AxiomClient::connect(addr).unwrap();
    let mut c2 = AxiomClient::connect(addr).unwrap();
    c1.ping().unwrap();

    // Client 1 subscribes to cyclic triangle incremental view on stream 42.
    let tri_aql = r#"
        FIND ?a, ?b, ?c IN "main"
        WHERE
          (kind: "rel:edge", parent: ?a, child: ?b),
          (kind: "rel:edge", parent: ?b, child: ?c),
          (kind: "rel:edge", parent: ?c, child: ?a)
    "#;
    assert_eq!(c1.subscribe_view(42, tri_aql).unwrap(), 0);

    // Client 2 appends a 3-edge triangle batch over the wire.
    let mut clk = axiom_core::HlcClock::new(1);
    let edges = [(1, 2, "e12"), (2, 3, "e23"), (3, 1, "e31")];
    let batch: Vec<Assertion> = edges
        .into_iter()
        .enumerate()
        .map(|(i, (p, c, name))| {
            Assertion::builder(
                AssertionId::from_label(name),
                k_edge,
                AssertionOp::Assert,
                clk.tick(10 + i as u64),
                actor,
            )
            .bind(r_parent, Atom::int64(p))
            .bind(r_child, Atom::int64(c))
            .build()
            .unwrap()
        })
        .collect();
    c2.append_batch(main, &batch).unwrap();

    // Client 1 polls its live subscription and receives exact delta!
    let (ins, del, delta_a) = c1.poll_view_delta(42).unwrap();
    assert_eq!(ins, 3);
    assert_eq!(del, 0);
    assert_eq!(delta_a, 3);

    // Query AQL, fork, diff, and profile over TCP.
    let res = c1.query_aql(tri_aql).unwrap();
    assert!(res.contains("(3 row(s))"), "unexpected response: {res}");

    let branch = FrameId::from_label("frame:net-branch");
    c2.fork(main, branch).unwrap();
    let diff = c1.diff(main, branch).unwrap();
    assert!(diff.contains("added=0"));

    let prof = c1.profile().unwrap();
    assert_eq!(prof.total_assertions, 3);
    assert_eq!(prof.live_frames, 2);
    assert_eq!(prof.active_subscriptions, 1);

    drop(c1);
    drop(c2);
    server.shutdown();
}
