//! Multi-client TCP server exposing `ConcurrentAxiom<V>` over `AXNP` v1 with clean shutdown
//! and per-stream server-side [`IncrementalView`] subscriptions.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use axiom_concurrency::ConcurrentAxiom;
use axiom_query::{IncrementalView, QueryEngine, QueryResult, describe_frame_diff};
use axiom_storage::Vfs;

use crate::error::NetError;
use crate::wire::{
    ServerProfile, WireFrame, WireOp, compute_32bucket_digest, decode_append_batch_payload,
    decode_bucket_fetch_req, decode_frame_pair, encode_assertion_list, encode_merkle_digest,
    encode_view_delta, merkle_bucket_of, read_wire_frame_with_poll, write_wire_frame,
};

const MAX_FRAME_READ_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_FRAME_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONCURRENT_CLIENTS: usize = 64;
const MAX_SUBS_PER_CONN: usize = 64;

/// Multi-threaded TCP server serving `AXNP` v1 clients against a [`ConcurrentAxiom`].
pub struct AxiomServer<V: Vfs + Send + Sync + 'static> {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    _phantom: std::marker::PhantomData<V>,
}

impl<V: Vfs + Send + Sync + 'static> AxiomServer<V> {
    pub fn bind(bind_addr: &str, db: ConcurrentAxiom<V>) -> Result<Self, NetError> {
        let listener = TcpListener::bind(bind_addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&shutdown);
        let active_subs = Arc::new(AtomicU64::new(0));

        let accept_thread = thread::spawn(move || {
            let mut workers: Vec<JoinHandle<()>> = Vec::new();
            while !stop_flag.load(Ordering::Acquire) {
                reap_finished_workers(&mut workers);
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        if workers.len() >= MAX_CONCURRENT_CLIENTS {
                            drop(stream);
                            thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        let db_c = db.clone();
                        let subs_c = Arc::clone(&active_subs);
                        let stop_c = Arc::clone(&stop_flag);
                        workers.push(thread::spawn(move || {
                            handle_connection(stream, db_c, subs_c, stop_c);
                        }));
                    }
                    Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });

        Ok(Self {
            addr,
            shutdown,
            accept_thread: Some(accept_thread),
            _phantom: std::marker::PhantomData,
        })
    }

    pub const fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Signals clean shutdown and waits for the accept loop and active workers to exit.
    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl<V: Vfs + Send + Sync + 'static> Drop for AxiomServer<V> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn reap_finished_workers(workers: &mut Vec<JoinHandle<()>>) {
    let mut i = 0;
    while i < workers.len() {
        if workers[i].is_finished() {
            let _ = workers.swap_remove(i).join();
        } else {
            i += 1;
        }
    }
}

struct ConnViewsGuard {
    views: BTreeMap<u32, IncrementalView>,
    active_subs: Arc<AtomicU64>,
}

impl Drop for ConnViewsGuard {
    fn drop(&mut self) {
        let count = self.views.len() as u64;
        if count > 0 {
            self.active_subs.fetch_sub(count, Ordering::AcqRel);
        }
    }
}

fn handle_connection<V: Vfs + Send + Sync + 'static>(
    mut stream: TcpStream,
    db: ConcurrentAxiom<V>,
    active_subs: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let _ = stream.set_write_timeout(Some(MAX_FRAME_WRITE_TIMEOUT));
    let mut conn_views = ConnViewsGuard {
        views: BTreeMap::new(),
        active_subs,
    };
    while !stop.load(Ordering::Acquire) {
        let req = match read_wire_frame_with_poll(
            &mut stream,
            || stop.load(Ordering::Acquire),
            MAX_FRAME_READ_TIMEOUT,
        ) {
            Ok(Some(f)) => f,
            Ok(None) => continue,
            Err(_) => break,
        };
        let sid = req.stream_id;
        let resp = dispatch_frame(&db, &mut conn_views.views, &conn_views.active_subs, req);
        let to_send = if resp.payload.len() > crate::wire::MAX_WIRE_PAYLOAD_LEN {
            WireFrame {
                stream_id: sid,
                op: WireOp::Err,
                payload: format!(
                    "response payload {} exceeds max {} bytes",
                    resp.payload.len(),
                    crate::wire::MAX_WIRE_PAYLOAD_LEN
                )
                .into_bytes(),
            }
        } else {
            resp
        };
        if write_wire_frame(&mut stream, &to_send).is_err() {
            break;
        }
    }
}

fn dispatch_frame<V: Vfs + Send + Sync + 'static>(
    db: &ConcurrentAxiom<V>,
    views: &mut BTreeMap<u32, IncrementalView>,
    active_subs: &AtomicU64,
    req: WireFrame,
) -> WireFrame {
    let sid = req.stream_id;
    let err_frame = |msg: String| WireFrame {
        stream_id: sid,
        op: WireOp::Err,
        payload: msg.into_bytes(),
    };

    match req.op {
        WireOp::Ping => WireFrame {
            stream_id: sid,
            op: WireOp::Pong,
            payload: b"PONG".to_vec(),
        },
        WireOp::AppendBatch => match decode_append_batch_payload(&req.payload) {
            Ok((fid, assertions)) => {
                let res = db.write(|eng| eng.append_batch(fid, &assertions));
                match res {
                    Ok(()) => WireFrame {
                        stream_id: sid,
                        op: WireOp::Ok,
                        payload: Vec::new(),
                    },
                    Err(e) => err_frame(e.to_string()),
                }
            }
            Err(e) => err_frame(e.to_string()),
        },
        WireOp::ForkFrame => match decode_frame_pair(&req.payload) {
            Ok((base, new_fid)) => match db.write(|eng| eng.fork(base, new_fid)) {
                Ok(_) => WireFrame {
                    stream_id: sid,
                    op: WireOp::Ok,
                    payload: Vec::new(),
                },
                Err(e) => err_frame(e.to_string()),
            },
            Err(e) => err_frame(e.to_string()),
        },
        WireOp::DiffFrames => match decode_frame_pair(&req.payload) {
            Ok((left, right)) => match db.read(|eng| {
                eng.diff(left, right)
                    .map(|diff| format_diff_text(eng, &diff))
            }) {
                Ok(text) => WireFrame {
                    stream_id: sid,
                    op: WireOp::Ok,
                    payload: text.into_bytes(),
                },
                Err(e) => err_frame(e.to_string()),
            },
            Err(e) => err_frame(e.to_string()),
        },
        WireOp::QueryAql => match String::from_utf8(req.payload) {
            Ok(aql) => match db.read(|eng| {
                QueryEngine::execute(eng, &aql).map(|res| format_query_result(eng, res))
            }) {
                Ok(text) => WireFrame {
                    stream_id: sid,
                    op: WireOp::Ok,
                    payload: text.into_bytes(),
                },
                Err(e) => err_frame(e.to_string()),
            },
            Err(e) => err_frame(e.to_string()),
        },
        WireOp::SubscribeView => match String::from_utf8(req.payload) {
            Ok(aql) => {
                if !views.contains_key(&sid) && views.len() >= MAX_SUBS_PER_CONN {
                    return err_frame(format!(
                        "connection reached max {MAX_SUBS_PER_CONN} subscribed views"
                    ));
                }
                match db.read(|eng| IncrementalView::create(eng, &aql)) {
                    Ok(view) => {
                        let initial_rows = view.rows().len() as u64;
                        if views.insert(sid, view).is_none() {
                            active_subs.fetch_add(1, Ordering::AcqRel);
                        }
                        WireFrame {
                            stream_id: sid,
                            op: WireOp::Ok,
                            payload: initial_rows.to_le_bytes().to_vec(),
                        }
                    }
                    Err(e) => err_frame(e.to_string()),
                }
            }
            Err(e) => err_frame(e.to_string()),
        },
        WireOp::PollViewDelta => {
            let Some(view) = views.get_mut(&sid) else {
                return err_frame(format!("no subscribed view for stream_id {sid}"));
            };
            match db.read(|eng| view.refresh(eng)) {
                Ok(delta) => WireFrame {
                    stream_id: sid,
                    op: WireOp::ViewDeltaPush,
                    payload: encode_view_delta(
                        delta.inserted_rows.len() as u64,
                        delta.deleted_rows.len() as u64,
                        delta.delta_assertions_processed as u64,
                    ),
                },
                Err(e) => err_frame(e.to_string()),
            }
        }
        WireOp::Profile => {
            let sub_count = active_subs.load(Ordering::Acquire);
            let profile = db.read(|eng| {
                let ds = eng.dual_strata_stats();
                ServerProfile {
                    hot_active_assertions: ds.hot_active_assertions as u64,
                    cold_historical_assertions: ds.cold_historical_assertions as u64,
                    total_assertions: ds.total_assertions as u64,
                    live_frames: ds.live_frames as u64,
                    pinned_frames: ds.pinned_frames as u64,
                    vector_count: eng.index().vector.len() as u64,
                    segment_count: eng.segment_count() as u64,
                    active_subscriptions: sub_count,
                }
            });
            WireFrame {
                stream_id: sid,
                op: WireOp::Ok,
                payload: profile.encode(),
            }
        }
        WireOp::GetMerkleDigest => {
            if req.payload.len() != 16 {
                return err_frame("GetMerkleDigest requires 16-byte FrameId".to_owned());
            }
            let fid = axiom_core::FrameId::from_le_bytes(
                req.payload.try_into().expect("16 bytes checked"),
            );
            match db.read(|eng| compute_32bucket_digest(eng, fid)) {
                Ok((buckets, count)) => WireFrame {
                    stream_id: sid,
                    op: WireOp::MerkleDigestResp,
                    payload: encode_merkle_digest(&buckets, count),
                },
                Err(e) => err_frame(e.to_string()),
            }
        }
        WireOp::FetchBucketAssertions => match decode_bucket_fetch_req(&req.payload) {
            Ok((fid, mask)) => {
                let res = db.read(|eng| {
                    let (closure, _) = eng.frame_bitmaps(fid).map_err(|e| e.to_string())?;
                    let mut list = Vec::new();
                    for seq in closure.iter() {
                        if let Some(aid) = eng.index().causal.aid_of(seq)
                            && (mask & (1u32 << merkle_bucket_of(aid))) != 0
                            && let Some(a) = eng.get_assertion(aid)
                        {
                            list.push(a.clone());
                        }
                    }
                    list.sort_by_key(|a| (a.t_assert, a.aid));
                    encode_assertion_list(&list).map_err(|e| e.to_string())
                });
                match res {
                    Ok(payload) => WireFrame {
                        stream_id: sid,
                        op: WireOp::BucketAssertionsResp,
                        payload,
                    },
                    Err(msg) => err_frame(msg),
                }
            }
            Err(e) => err_frame(e.to_string()),
        },
        other => err_frame(format!("unexpected client op {other:?}")),
    }
}

fn format_diff_text<V: axiom_storage::Vfs>(
    engine: &axiom_engine::AxiomEngine<V>,
    d: &axiom_core::FrameDiff,
) -> String {
    let mut lines = vec![format!(
        "added={} retracted={} superseded={} removed={}",
        d.added.len(),
        d.retracted.len(),
        d.superseded.len(),
        d.removed_from_right_view.len()
    )];
    for r in describe_frame_diff(engine, d) {
        lines.push(format!(
            "  {} | {} | {} | {:?} | {}",
            r.status, r.aid, r.kind, r.op, r.summary
        ));
    }
    lines.join("\n")
}

fn format_query_result<V: axiom_storage::Vfs>(
    engine: &axiom_engine::AxiomEngine<V>,
    res: QueryResult,
) -> String {
    match res {
        QueryResult::Rows { columns, rows } => {
            let mut lines = vec![columns.join(" | ")];
            for row in &rows {
                let cells: Vec<String> = row.iter().map(|a| format!("{a:?}")).collect();
                lines.push(cells.join(" | "));
            }
            lines.push(format!("({} row(s))", rows.len()));
            lines.join("\n")
        }
        QueryResult::Diff(d) => format_diff_text(engine, &d),
        QueryResult::Assertions(a) => format!("{} assertion(s)", a.len()),
        QueryResult::Timeline(t) => format!("{} timeline entry(s)", t.len()),
        QueryResult::Explain(p) => p,
    }
}
