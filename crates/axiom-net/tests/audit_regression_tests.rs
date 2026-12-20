use std::io::Write;
use std::net::TcpStream;
use std::thread;
use std::time::Duration;

use axiom_concurrency::ConcurrentAxiom;
use axiom_core::Identity;
use axiom_engine::EngineConfig;
use axiom_net::{AxiomClient, AxiomServer, WireFrame, WireOp, read_wire_frame, write_wire_frame};
use axiom_storage::MemVfs;

#[test]
fn server_isolates_views_per_connection_and_cleans_up_on_disconnect() {
    let db = ConcurrentAxiom::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:net-iso")),
    )
    .unwrap();
    let mut server = AxiomServer::bind("127.0.0.1:0", db).unwrap();
    let addr = server.local_addr();

    let aql = r#"FIND ?x WHERE (kind: "item", subject: ?x)"#;
    let mut c1 = AxiomClient::connect(addr).unwrap();
    let mut c2 = AxiomClient::connect(addr).unwrap();

    // Same view stream_id=7 on two separate connections must NOT collide or hijack!
    assert_eq!(c1.subscribe_view(7, aql).unwrap(), 0);
    assert_eq!(c2.profile().unwrap().active_subscriptions, 1);
    assert!(c2.poll_view_delta(7).is_err());

    assert_eq!(c2.subscribe_view(7, aql).unwrap(), 0);
    assert_eq!(c1.profile().unwrap().active_subscriptions, 2);

    drop(c1);
    thread::sleep(Duration::from_millis(120));
    assert_eq!(c2.profile().unwrap().active_subscriptions, 1);

    drop(c2);
    thread::sleep(Duration::from_millis(120));
    let mut c3 = AxiomClient::connect(addr).unwrap();
    assert_eq!(c3.profile().unwrap().active_subscriptions, 0);
    server.shutdown();
}

#[test]
fn server_reassembles_fragmented_wire_frame_across_read_timeouts() {
    let db = ConcurrentAxiom::open(
        MemVfs::new(),
        EngineConfig::new(Identity::from_label("db:net-frag")),
    )
    .unwrap();
    let mut server = AxiomServer::bind("127.0.0.1:0", db).unwrap();
    let addr = server.local_addr();

    let mut raw = Vec::new();
    write_wire_frame(
        &mut raw,
        &WireFrame {
            stream_id: 99,
            op: WireOp::Ping,
            payload: Vec::new(),
        },
    )
    .unwrap();

    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_nodelay(true).unwrap();
    // Send header in two fragments separated by >50ms server read timeout.
    stream.write_all(&raw[..6]).unwrap();
    stream.flush().unwrap();
    thread::sleep(Duration::from_millis(90));
    stream.write_all(&raw[6..]).unwrap();
    stream.flush().unwrap();

    let resp = read_wire_frame(&mut stream).unwrap();
    assert_eq!(resp.stream_id, 99);
    assert_eq!(resp.op, WireOp::Pong);
    server.shutdown();
}

#[test]
fn client_rejects_mismatched_response_stream_id() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let req = read_wire_frame(&mut sock).unwrap();
        write_wire_frame(
            &mut sock,
            &WireFrame {
                stream_id: req.stream_id + 1,
                op: WireOp::Pong,
                payload: b"PONG".to_vec(),
            },
        )
        .unwrap();
    });

    let mut client = AxiomClient::connect(addr).unwrap();
    assert!(client.ping().is_err());
    srv.join().unwrap();
}
