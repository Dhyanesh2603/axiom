//! `axiom studio <dir> [--addr 127.0.0.1:7421] [--db-id <label>] [--demo]`
//! Zero-dependency HTTP/1.1 + dark-mode web UI for interactively exploring Axiom stores.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axiom_concurrency::ConcurrentAxiom;
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, CanonicalF32, FrameId, Identity, KindId, Literal,
    RoleId, SlotKeySpec,
};
use axiom_engine::EngineConfig;
use axiom_query::{QueryEngine, QueryResult, describe_frame_diff, resolve_frame_id};
use axiom_storage::{OsVfs, load_latest_manifest};

type FrameLabelMap = Arc<Mutex<BTreeMap<FrameId, String>>>;

const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_STUDIO_CONNS: usize = 32;
static APPEND_SEQ: AtomicU64 = AtomicU64::new(1);

struct ConnSlotGuard(Arc<AtomicUsize>);
impl Drop for ConnSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn run_studio(
    dir: &str,
    addr: &str,
    db_id_label: Option<&str>,
    demo: bool,
) -> Result<(), String> {
    let vfs = OsVfs::open(dir).map_err(|e| format!("open dir '{dir}': {e}"))?;
    let db_id = match db_id_label {
        Some(label) => Identity::from_label(label),
        None => match load_latest_manifest(&vfs).map_err(|e| format!("read manifest: {e}"))? {
            Some(m) => m.db_id,
            None => Identity::from_label("db:axiom-studio"),
        },
    };
    let db = ConcurrentAxiom::open(vfs, EngineConfig::new(db_id))
        .map_err(|e| format!("open concurrent engine: {e}"))?;

    let labels: FrameLabelMap = Arc::new(Mutex::new(BTreeMap::new()));
    let main_fid = db.read(|eng| eng.main_frame());
    labels
        .lock()
        .expect("labels lock")
        .insert(main_fid, "main".to_owned());

    if demo {
        seed_demo_if_empty(&db)?;
    }
    register_known_label(&db, &labels, "feature");

    let listener = TcpListener::bind(addr).map_err(|e| format!("bind '{addr}': {e}"))?;
    let bound = listener
        .local_addr()
        .map_err(|e| format!("local_addr: {e}"))?;
    println!("Axiom Studio listening on http://{bound} (dir={dir}, db_id={db_id})");
    if demo {
        println!(
            "Demo dataset enabled (sales + cyclic graph + embeddings + 'feature' branch seeded if store was empty)."
        );
    }
    println!("Press Ctrl+C to stop.");

    let active_conns = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if active_conns.load(Ordering::Acquire) >= MAX_STUDIO_CONNS {
            drop(stream);
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        active_conns.fetch_add(1, Ordering::AcqRel);
        let guard = ConnSlotGuard(Arc::clone(&active_conns));
        let db_c = db.clone();
        let labels_c = Arc::clone(&labels);
        let dir_c = dir.to_owned();
        let db_id_str = format!("{db_id}");
        thread::spawn(move || {
            let _slot = guard;
            let _ = handle_http(stream, &db_c, &labels_c, &dir_c, &db_id_str, bound);
        });
    }
    Ok(())
}

fn register_known_label(db: &ConcurrentAxiom<OsVfs>, labels: &FrameLabelMap, name: &str) {
    let fid = resolve_frame_id(name);
    if db.read(|eng| eng.get_frame(fid).is_some()) {
        labels
            .lock()
            .expect("labels lock")
            .insert(fid, name.to_owned());
    }
}

fn seed_demo_if_empty(db: &ConcurrentAxiom<OsVfs>) -> Result<(), String> {
    let is_empty = db.read(|eng| eng.dual_strata_stats().total_assertions == 0);
    if !is_empty {
        return Ok(());
    }
    db.write(|eng| {
        let main = eng.main_frame();
        let actor = Identity::from_label("actor:studio-demo");
        let k_sale = KindId::from_label("sale");
        let k_edge = KindId::from_label("rel:edge");
        let r_sub = RoleId::from_label("subject");
        let r_dept = RoleId::from_label("dept");
        let r_amt = RoleId::from_label("amount");
        let r_parent = RoleId::from_label("parent");
        let r_child = RoleId::from_label("child");

        eng.register_slot_key(k_edge, SlotKeySpec::roles([r_parent, r_child]));

        let sales: &[(&str, &str, i64)] = &[
            ("demo-s1", "books", 12),
            ("demo-s2", "books", 24),
            ("demo-s3", "books", 36),
            ("demo-s4", "games", 45),
            ("demo-s5", "games", 75),
            ("demo-s6", "music", 18),
            ("demo-s7", "music", 30),
            ("demo-s8", "music", 42),
        ];
        for (i, &(label, dept, amount)) in sales.iter().enumerate() {
            let ts = eng.clock().tick(100 + i as u64);
            let a = Assertion::builder(
                AssertionId::from_label(label),
                k_sale,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(r_sub, Atom::reference(Identity::from_label(label)))
            .bind(r_dept, Atom::utf8(dept))
            .bind(r_amt, Atom::int64(amount))
            .build()
            .map_err(|e| e.to_string())?;
            eng.append(main, a).map_err(|e| e.to_string())?;
            if i == 3 {
                eng.seal_segment().map_err(|e| e.to_string())?;
            }
        }
        // Seal a second segment so compaction visibly reduces 2+ segments -> 1!
        eng.seal_segment().map_err(|e| e.to_string())?;

        let edges: &[(&str, &str, &str)] = &[
            ("demo-e1", "node-a", "node-b"),
            ("demo-e2", "node-b", "node-c"),
            ("demo-e3", "node-c", "node-a"),
            ("demo-e4", "node-b", "node-d"),
        ];
        for (i, &(label, parent, child)) in edges.iter().enumerate() {
            let ts = eng.clock().tick(200 + i as u64);
            let a = Assertion::builder(
                AssertionId::from_label(label),
                k_edge,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(r_parent, Atom::utf8(parent))
            .bind(r_child, Atom::utf8(child))
            .build()
            .map_err(|e| e.to_string())?;
            eng.append(main, a).map_err(|e| e.to_string())?;
        }

        // Seed 4-d embeddings for interactive HNSW SIMILAR exploration.
        let k_doc = KindId::from_label("doc:emb");
        let r_vec = RoleId::from_label("vec");
        eng.register_slot_key(k_doc, SlotKeySpec::roles([r_sub]));
        let docs: &[(&str, &str, [f32; 4])] = &[
            ("demo-d1", "Doc#hypergraph", [0.95, 0.15, 0.05, 0.02]),
            ("demo-d2", "Doc#bitemporal", [0.82, 0.45, 0.10, 0.05]),
            ("demo-d3", "Doc#hnsw-vector", [0.12, 0.96, 0.18, 0.08]),
            ("demo-d4", "Doc#crdt-rga", [0.08, 0.14, 0.94, 0.25]),
        ];
        for (i, &(label, doc_id, vec)) in docs.iter().enumerate() {
            let ts = eng.clock().tick(250 + i as u64);
            let vec_atom = Atom::Lit(Literal::VecF32(
                vec.into_iter().map(CanonicalF32::new).collect(),
            ));
            let a = Assertion::builder(
                AssertionId::from_label(label),
                k_doc,
                AssertionOp::Assert,
                ts,
                actor,
            )
            .bind(r_sub, Atom::reference(Identity::from_label(doc_id)))
            .bind(r_vec, vec_atom)
            .build()
            .map_err(|e| e.to_string())?;
            eng.append(main, a).map_err(|e| e.to_string())?;
        }

        // Fork a diverged `feature` branch so DIFF("main", "feature") & MERGE work out of the box.
        let feat = resolve_frame_id("feature");
        eng.fork(main, feat).map_err(|e| e.to_string())?;
        let ts_fs = eng.clock().tick(300);
        let feat_sale = Assertion::builder(
            AssertionId::from_label("demo-f-s1"),
            k_sale,
            AssertionOp::Assert,
            ts_fs,
            actor,
        )
        .bind(r_sub, Atom::reference(Identity::from_label("demo-f-s1")))
        .bind(r_dept, Atom::utf8("books"))
        .bind(r_amt, Atom::int64(99))
        .build()
        .map_err(|e| e.to_string())?;
        eng.append(feat, feat_sale).map_err(|e| e.to_string())?;
        let ts_fe = eng.clock().tick(301);
        let feat_edge = Assertion::builder(
            AssertionId::from_label("demo-f-e1"),
            k_edge,
            AssertionOp::Assert,
            ts_fe,
            actor,
        )
        .bind(r_parent, Atom::utf8("node-d"))
        .bind(r_child, Atom::utf8("node-e"))
        .build()
        .map_err(|e| e.to_string())?;
        eng.append(feat, feat_edge).map_err(|e| e.to_string())?;
        Ok(())
    })
}

fn read_bounded_line(
    reader: &mut BufReader<TcpStream>,
    max_len: usize,
) -> Result<Option<String>, ()> {
    let mut buf = Vec::new();
    let mut limited = reader.take((max_len as u64) + 1);
    let n = limited.read_until(b'\n', &mut buf).map_err(|_| ())?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_len {
        return Err(());
    }
    String::from_utf8(buf).map(Some).map_err(|_| ())
}

fn is_allowed_host(host: &str, bound: SocketAddr) -> bool {
    let host_lc = host.trim().to_ascii_lowercase();
    let port = bound.port();
    if bound.ip().is_loopback() {
        host_lc == format!("127.0.0.1:{port}")
            || host_lc == format!("localhost:{port}")
            || host_lc == format!("[::1]:{port}")
            || host_lc == bound.to_string().to_ascii_lowercase()
    } else {
        host_lc == bound.to_string().to_ascii_lowercase()
    }
}

fn is_allowed_origin(origin: &str, bound: SocketAddr) -> bool {
    let Some(rest) = origin.trim().strip_prefix("http://") else {
        return false;
    };
    is_allowed_host(rest.trim_end_matches('/'), bound)
}

fn handle_http(
    stream: TcpStream,
    db: &ConcurrentAxiom<OsVfs>,
    labels: &FrameLabelMap,
    dir: &str,
    db_id_str: &str,
    bound: SocketAddr,
) -> Result<(), String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut writer = stream;

    let request_line = match read_bounded_line(&mut reader, MAX_REQUEST_LINE_BYTES) {
        Ok(Some(line)) => line,
        Ok(None) => return Ok(()),
        Err(()) => {
            return write_json(
                &mut writer,
                "414 URI Too Long",
                r#"{"ok":false,"error":"request line invalid or too long"}"#,
            );
        }
    };
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return write_json(
            &mut writer,
            "400 Bad Request",
            r#"{"ok":false,"error":"bad request line"}"#,
        );
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or(parts[1]);

    let mut content_length: Option<usize> = None;
    let mut host_header: Option<String> = None;
    let mut origin_header: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut header_bytes = 0usize;
    let mut header_count = 0usize;
    loop {
        let line = match read_bounded_line(&mut reader, MAX_HEADER_BYTES) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(()) => {
                return write_json(
                    &mut writer,
                    "431 Request Header Fields Too Large",
                    r#"{"ok":false,"error":"header too large or invalid UTF-8"}"#,
                );
            }
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        header_count += 1;
        header_bytes = header_bytes.saturating_add(line.len());
        if header_count > MAX_HEADERS || header_bytes > MAX_HEADER_BYTES {
            return write_json(
                &mut writer,
                "431 Request Header Fields Too Large",
                r#"{"ok":false,"error":"too many headers"}"#,
            );
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("transfer-encoding") {
                return write_json(
                    &mut writer,
                    "501 Not Implemented",
                    r#"{"ok":false,"error":"transfer-encoding not supported"}"#,
                );
            } else if key.eq_ignore_ascii_case("content-length") {
                let parsed = match val.parse::<usize>() {
                    Ok(n) => n,
                    Err(_) => {
                        return write_json(
                            &mut writer,
                            "400 Bad Request",
                            r#"{"ok":false,"error":"invalid Content-Length header"}"#,
                        );
                    }
                };
                if content_length.is_some() {
                    return write_json(
                        &mut writer,
                        "400 Bad Request",
                        r#"{"ok":false,"error":"duplicate Content-Length header"}"#,
                    );
                }
                content_length = Some(parsed);
            } else if key.eq_ignore_ascii_case("host") {
                host_header = Some(val.to_owned());
            } else if key.eq_ignore_ascii_case("origin") {
                origin_header = Some(val.to_owned());
            } else if key.eq_ignore_ascii_case("content-type") {
                content_type = Some(val.to_owned());
            }
        }
    }

    if let Some(ref host) = host_header
        && !is_allowed_host(host, bound)
    {
        return write_json(
            &mut writer,
            "403 Forbidden",
            r#"{"ok":false,"error":"disallowed Host header"}"#,
        );
    }
    if let Some(ref origin) = origin_header
        && !is_allowed_origin(origin, bound)
    {
        return write_json(
            &mut writer,
            "403 Forbidden",
            r#"{"ok":false,"error":"cross-origin request blocked"}"#,
        );
    }

    let body_len = content_length.unwrap_or(0);
    if body_len > MAX_HTTP_BODY_BYTES {
        return write_json(
            &mut writer,
            "413 Payload Too Large",
            r#"{"ok":false,"error":"request body exceeds 1 MiB limit"}"#,
        );
    }

    let mut body = vec![0u8; body_len];
    if body_len > 0 {
        reader.read_exact(&mut body).map_err(|e| e.to_string())?;
    }
    let body_str = match std::str::from_utf8(&body) {
        Ok(s) => s,
        Err(_) => {
            return write_json(
                &mut writer,
                "400 Bad Request",
                r#"{"ok":false,"error":"request body must be valid UTF-8"}"#,
            );
        }
    };

    if method == "POST" {
        let is_json = content_type.as_deref().is_some_and(|ct| {
            ct.split(';')
                .next()
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
        });
        if !is_json {
            return write_json(
                &mut writer,
                "415 Unsupported Media Type",
                r#"{"ok":false,"error":"POST endpoints require Content-Type: application/json"}"#,
            );
        }
    }

    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => write_response(
            &mut writer,
            "200 OK",
            "text/html; charset=utf-8",
            STUDIO_HTML.as_bytes(),
        ),
        ("GET", "/favicon.ico") => {
            write_response(&mut writer, "204 No Content", "image/x-icon", &[])
        }
        ("GET", "/api/profile") => {
            let json = build_profile_json(db, dir, db_id_str);
            write_json(&mut writer, "200 OK", &json)
        }
        ("GET", "/api/frames") => {
            let json = build_frames_json(db, labels);
            write_json(&mut writer, "200 OK", &json)
        }
        ("POST", "/api/query") => {
            let obj = match parse_json_object(body_str) {
                Ok(o) => o,
                Err(msg) => {
                    return write_json(
                        &mut writer,
                        "400 Bad Request",
                        &format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
                    );
                }
            };
            let aql = match obj.get("aql") {
                Some(JsonVal::Str(s)) => s.clone(),
                _ => {
                    return write_json(
                        &mut writer,
                        "400 Bad Request",
                        r#"{"ok":false,"error":"JSON body must contain string field 'aql'"}"#,
                    );
                }
            };
            let (status, json) = run_query_json(db, &aql);
            write_json(&mut writer, status, &json)
        }
        ("POST", "/api/append") => {
            let (status, json) = run_append_json(db, labels, body_str);
            write_json(&mut writer, status, &json)
        }
        ("POST", "/api/retract") => {
            let (status, json) = run_retract_json(db, labels, body_str);
            write_json(&mut writer, status, &json)
        }
        ("POST", "/api/fork") => {
            let (status, json) = run_fork_json(db, labels, body_str);
            write_json(&mut writer, status, &json)
        }
        ("POST", "/api/pin") => {
            let (status, json) = run_pin_json(db, labels, body_str);
            write_json(&mut writer, status, &json)
        }
        ("POST", "/api/merge") => {
            let (status, json) = run_merge_json(db, labels, body_str);
            write_json(&mut writer, status, &json)
        }
        ("POST", "/api/compact") => {
            let (status, json) = run_compact_json(db);
            write_json(&mut writer, status, &json)
        }
        _ => write_json(
            &mut writer,
            "404 Not Found",
            r#"{"ok":false,"error":"route not found"}"#,
        ),
    }
}

fn build_profile_json(db: &ConcurrentAxiom<OsVfs>, dir: &str, db_id_str: &str) -> String {
    db.read(|eng| {
        let ds = eng.dual_strata_stats();
        let cs = eng.cache_stats();
        format!(
            concat!(
                "{{\"ok\":true,\"version\":\"{}\",\"dir\":\"{}\",\"db_id\":\"{}\",",
                "\"total_assertions\":{},\"hot_active\":{},\"cold_historical\":{},",
                "\"live_frames\":{},\"pinned_frames\":{},\"segments\":{},",
                "\"unsealed_wal\":{},\"vectors\":{},\"index_generation\":{},",
                "\"cache_hits\":{},\"cache_misses\":{},\"cache_evictions\":{},",
                "\"cache_budget_bytes\":{}}}"
            ),
            json_escape(env!("CARGO_PKG_VERSION")),
            json_escape(dir),
            json_escape(db_id_str),
            ds.total_assertions,
            ds.hot_active_assertions,
            ds.cold_historical_assertions,
            ds.live_frames,
            ds.pinned_frames,
            eng.segment_count(),
            eng.unsealed_count(),
            eng.index().vector.len(),
            eng.index().generation(),
            cs.hits,
            cs.misses,
            cs.evictions,
            cs.budget_bytes,
        )
    })
}

fn resolve_studio_frame(label: &str, labels: &FrameLabelMap) -> FrameId {
    let trimmed = label.trim();
    if trimmed.eq_ignore_ascii_case("main") {
        return FrameId::from_label("frame:main");
    }
    if let Some((&fid, _)) = labels
        .lock()
        .expect("labels lock")
        .iter()
        .find(|(_, v)| v.as_str() == trimmed)
    {
        return fid;
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        && let Ok(val) = u128::from_str_radix(hex, 16)
    {
        return FrameId::from_identity(Identity::from_u128(val));
    }
    if trimmed.len() == 32
        && let Ok(val) = u128::from_str_radix(trimmed, 16)
    {
        return FrameId::from_identity(Identity::from_u128(val));
    }
    resolve_frame_id(trimmed)
}

fn build_frames_json(db: &ConcurrentAxiom<OsVfs>, labels: &FrameLabelMap) -> String {
    let known = labels.lock().expect("labels lock").clone();
    let mut entries = db.read(|eng| {
        eng.frames_iter()
            .map(|(&fid, frame)| {
                let label = known
                    .get(&fid)
                    .cloned()
                    .unwrap_or_else(|| format!("{fid}"));
                let active_count = eng
                    .frame_bitmaps(fid)
                    .map(|(c, s)| c.difference_iter(s).count())
                    .unwrap_or(0);
                let valid_at = match frame.valid_at {
                    Some(t) => t.to_string(),
                    None => "null".to_owned(),
                };
                format!(
                    "{{\"id\":\"{}\",\"label\":\"{}\",\"read_only\":{},\"valid_at\":{},\"active_count\":{},\"is_main\":{}}}",
                    json_escape(&format!("{fid}")),
                    json_escape(&label),
                    frame.read_only,
                    valid_at,
                    active_count,
                    fid == eng.main_frame()
                )
            })
            .collect::<Vec<_>>()
    });
    entries.sort_by(|a, b| {
        let a_main = a.contains("\"is_main\":true");
        let b_main = b.contains("\"is_main\":true");
        b_main.cmp(&a_main).then_with(|| a.cmp(b))
    });
    format!("{{\"ok\":true,\"frames\":[{}]}}", entries.join(","))
}

fn run_query_json(db: &ConcurrentAxiom<OsVfs>, aql: &str) -> (&'static str, String) {
    if aql.trim().is_empty() {
        return (
            "400 Bad Request",
            r#"{"ok":false,"error":"AQL query cannot be empty"}"#.to_owned(),
        );
    }
    match db.read(|eng| {
        let res = QueryEngine::execute(eng, aql)?;
        let out = match res {
            QueryResult::Rows { columns, rows } => {
                let cols_json = columns
                    .iter()
                    .map(|c| format!("\"{}\"", json_escape(c)))
                    .collect::<Vec<_>>()
                    .join(",");
                let rows_json = rows
                    .iter()
                    .map(|row| {
                        let cells = row
                            .iter()
                            .map(|a| format!("\"{}\"", json_escape(&format_atom(a))))
                            .collect::<Vec<_>>()
                            .join(",");
                        format!("[{cells}]")
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "{{\"ok\":true,\"kind\":\"rows\",\"columns\":[{cols_json}],\"rows\":[{rows_json}],\"count\":{}}}",
                    rows.len()
                )
            }
            QueryResult::Explain(plan) => format!(
                "{{\"ok\":true,\"kind\":\"explain\",\"text\":\"{}\"}}",
                json_escape(&plan)
            ),
            QueryResult::Diff(diff) => {
                let text = format!(
                    "DIFF({} -> {}): added={} retracted={} superseded={} removed={}",
                    diff.left,
                    diff.right,
                    diff.added.len(),
                    diff.retracted.len(),
                    diff.superseded.len(),
                    diff.removed_from_right_view.len()
                );
                let delta_rows = describe_frame_diff(eng, &diff);
                let rows_json = delta_rows
                    .iter()
                    .map(|r| {
                        format!(
                            "[\"{}\",\"{}\",\"{}\",\"{:?}\",\"[{}..{})\",\"{}\"]",
                            json_escape(r.status),
                            json_escape(&format!("{}", r.aid)),
                            json_escape(&format!("{}", r.kind)),
                            r.op,
                            r.t_valid_start,
                            r.t_valid_end,
                            json_escape(&r.summary)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "{{\"ok\":true,\"kind\":\"diff\",\"text\":\"{}\",\"columns\":[\"status\",\"aid\",\"kind\",\"op\",\"t_valid\",\"summary\"],\"rows\":[{rows_json}],\"count\":{}}}",
                    json_escape(&text),
                    delta_rows.len()
                )
            }
            QueryResult::Assertions(items) => {
                let rows_json = items
                    .iter()
                    .map(|a| {
                        format!(
                            "[\"{}\",\"{}\",\"{:?}\",\"{}\"]",
                            json_escape(&format!("{}", a.aid)),
                            json_escape(&format!("{}", a.kind)),
                            a.op,
                            json_escape(&format!("{}", a.t_assert))
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "{{\"ok\":true,\"kind\":\"rows\",\"columns\":[\"aid\",\"kind\",\"op\",\"t_assert\"],\"rows\":[{rows_json}],\"count\":{}}}",
                    items.len()
                )
            }
            QueryResult::Timeline(entries) => {
                let rows_json = entries
                    .iter()
                    .map(|e| {
                        format!(
                            "[\"{}\",\"{}\",\"{}\",\"{}\",\"{:?}\"]",
                            json_escape(&format!("{}", e.assertion.aid)),
                            e.active_in_frame,
                            json_escape(&format!("{}", e.assertion.t_assert)),
                            json_escape(&format!("{}", e.assertion.kind)),
                            e.assertion.op
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "{{\"ok\":true,\"kind\":\"rows\",\"columns\":[\"aid\",\"active\",\"t_assert\",\"kind\",\"op\"],\"rows\":[{rows_json}],\"count\":{}}}",
                    entries.len()
                )
            }
        };
        Ok::<_, axiom_query::QueryError>(out)
    }) {
        Ok(json) => ("200 OK", json),
        Err(e) => (
            "400 Bad Request",
            format!(
                "{{\"ok\":false,\"error\":\"{}\"}}",
                json_escape(&e.to_string())
            ),
        ),
    }
}

fn run_append_json(
    db: &ConcurrentAxiom<OsVfs>,
    labels: &FrameLabelMap,
    body: &str,
) -> (&'static str, String) {
    let obj = match parse_json_object(body) {
        Ok(o) => o,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let kind_label = match obj.get("kind") {
        Some(JsonVal::Str(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        Some(JsonVal::Str(_)) | Some(JsonVal::Null) | None => "sale".to_owned(),
        _ => {
            return (
                "400 Bad Request",
                r#"{"ok":false,"error":"field 'kind' must be a string"}"#.to_owned(),
            );
        }
    };
    let subject = match obj.get("subject") {
        Some(JsonVal::Str(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        Some(JsonVal::Str(_)) | Some(JsonVal::Null) | None => {
            let seq = APPEND_SEQ.fetch_add(1, Ordering::Relaxed);
            format!("item-{seq}")
        }
        _ => {
            return (
                "400 Bad Request",
                r#"{"ok":false,"error":"field 'subject' must be a string"}"#.to_owned(),
            );
        }
    };
    let dept = match obj.get("dept") {
        Some(JsonVal::Str(s)) => s.clone(),
        Some(JsonVal::Null) | None => String::new(),
        _ => {
            return (
                "400 Bad Request",
                r#"{"ok":false,"error":"field 'dept' must be a string"}"#.to_owned(),
            );
        }
    };
    let amount_opt = match obj.get("amount") {
        None | Some(JsonVal::Null) => None,
        Some(JsonVal::Num(raw)) => match raw.parse::<i64>() {
            Ok(v) => Some(v),
            Err(_) => {
                return (
                    "400 Bad Request",
                    r#"{"ok":false,"error":"field 'amount' must be a valid int64"}"#.to_owned(),
                );
            }
        },
        Some(JsonVal::Str(s)) if s.trim().is_empty() => None,
        Some(JsonVal::Str(s)) => match s.trim().parse::<i64>() {
            Ok(v) => Some(v),
            Err(_) => {
                return (
                    "400 Bad Request",
                    r#"{"ok":false,"error":"field 'amount' must be a valid int64"}"#.to_owned(),
                );
            }
        },
        _ => {
            return (
                "400 Bad Request",
                r#"{"ok":false,"error":"field 'amount' must be an int64"}"#.to_owned(),
            );
        }
    };
    let value_str = match obj.get("value") {
        Some(JsonVal::Str(s)) => s.clone(),
        Some(JsonVal::Null) | None => String::new(),
        _ => {
            return (
                "400 Bad Request",
                r#"{"ok":false,"error":"field 'value' must be a string"}"#.to_owned(),
            );
        }
    };

    let frame_label = match obj.get("frame") {
        Some(JsonVal::Str(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        Some(JsonVal::Str(_)) | Some(JsonVal::Null) | None => "main".to_owned(),
        _ => {
            return (
                "400 Bad Request",
                r#"{"ok":false,"error":"field 'frame' must be a string"}"#.to_owned(),
            );
        }
    };
    let target_frame = resolve_studio_frame(&frame_label, labels);

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = APPEND_SEQ.fetch_add(1, Ordering::Relaxed);
    let aid_label = format!("studio:{kind_label}:{subject}:{nonce}:{seq}");

    let res = db.write(|eng| {
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let ts = eng.clock().tick(wall_ms);
        let mut builder = Assertion::builder(
            AssertionId::from_label(&aid_label),
            KindId::from_label(&kind_label),
            AssertionOp::Assert,
            ts,
            Identity::from_label("actor:studio-ui"),
        )
        .bind(
            RoleId::from_label("subject"),
            Atom::reference(Identity::from_label(&subject)),
        );
        if !dept.trim().is_empty() {
            builder = builder.bind(RoleId::from_label("dept"), Atom::utf8(dept.trim()));
        }
        if let Some(amt) = amount_opt {
            builder = builder.bind(RoleId::from_label("amount"), Atom::int64(amt));
        }
        if !value_str.trim().is_empty() {
            builder = builder.bind(RoleId::from_label("value"), Atom::utf8(value_str.trim()));
        }
        let assertion = builder.build().map_err(|e| e.to_string())?;
        let aid = assertion.aid;
        eng.append(target_frame, assertion)
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(format!("{aid}"))
    });

    match res {
        Ok(aid) => (
            "200 OK",
            format!("{{\"ok\":true,\"aid\":\"{}\"}}", json_escape(&aid)),
        ),
        Err(e) => (
            "400 Bad Request",
            format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e)),
        ),
    }
}

fn parse_optional_string<'a>(
    obj: &'a BTreeMap<String, JsonVal>,
    field: &str,
    default: &'a str,
) -> Result<String, String> {
    match obj.get(field) {
        None | Some(JsonVal::Null) => Ok(default.to_owned()),
        Some(JsonVal::Str(s)) if !s.trim().is_empty() => Ok(s.trim().to_owned()),
        Some(JsonVal::Str(_)) => Ok(default.to_owned()),
        _ => Err(format!("field '{field}' must be a string")),
    }
}

fn parse_required_string(obj: &BTreeMap<String, JsonVal>, field: &str) -> Result<String, String> {
    match obj.get(field) {
        Some(JsonVal::Str(s)) if !s.trim().is_empty() => Ok(s.trim().to_owned()),
        _ => Err(format!(
            "JSON body must contain non-empty string field '{field}'"
        )),
    }
}

fn resolve_assertion_id_input(raw: &str) -> AssertionId {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))
        && let Ok(val) = u128::from_str_radix(hex, 16)
    {
        return AssertionId::from_identity(Identity::from_u128(val));
    }
    if s.len() == 32
        && let Ok(val) = u128::from_str_radix(s, 16)
    {
        return AssertionId::from_identity(Identity::from_u128(val));
    }
    AssertionId::from_label(s)
}

fn run_fork_json(
    db: &ConcurrentAxiom<OsVfs>,
    labels: &FrameLabelMap,
    body: &str,
) -> (&'static str, String) {
    let obj = match parse_json_object(body) {
        Ok(o) => o,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let base_name = match parse_optional_string(&obj, "base", "main") {
        Ok(s) => s,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let name = match parse_required_string(&obj, "name") {
        Ok(s) => s,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let base_fid = resolve_studio_frame(&base_name, labels);
    let new_fid = resolve_frame_id(&name);
    match db.write(|eng| eng.fork(base_fid, new_fid).map_err(|e| e.to_string())) {
        Ok(fid) => {
            labels
                .lock()
                .expect("labels lock")
                .insert(fid, name.clone());
            (
                "200 OK",
                format!(
                    "{{\"ok\":true,\"frame\":\"{}\",\"label\":\"{}\"}}",
                    json_escape(&format!("{fid}")),
                    json_escape(&name)
                ),
            )
        }
        Err(e) => (
            "400 Bad Request",
            format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e)),
        ),
    }
}

fn run_pin_json(
    db: &ConcurrentAxiom<OsVfs>,
    labels: &FrameLabelMap,
    body: &str,
) -> (&'static str, String) {
    let obj = match parse_json_object(body) {
        Ok(o) => o,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let base_name = match parse_optional_string(&obj, "base", "main") {
        Ok(s) => s,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let name = match parse_required_string(&obj, "name") {
        Ok(s) => s,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let valid_at = match obj.get("valid_at") {
        None | Some(JsonVal::Null) => None,
        Some(JsonVal::Str(s)) if s.trim().is_empty() => None,
        Some(JsonVal::Num(raw)) => match raw.parse::<i64>() {
            Ok(v) => Some(v),
            Err(_) => {
                return (
                    "400 Bad Request",
                    r#"{"ok":false,"error":"field 'valid_at' must be an int64"}"#.to_owned(),
                );
            }
        },
        Some(JsonVal::Str(s)) => match s.trim().parse::<i64>() {
            Ok(v) => Some(v),
            Err(_) => {
                return (
                    "400 Bad Request",
                    r#"{"ok":false,"error":"field 'valid_at' must be an int64"}"#.to_owned(),
                );
            }
        },
        _ => {
            return (
                "400 Bad Request",
                r#"{"ok":false,"error":"field 'valid_at' must be an int64"}"#.to_owned(),
            );
        }
    };
    let base_fid = resolve_studio_frame(&base_name, labels);
    let pinned_fid = resolve_frame_id(&name);
    match db.write(|eng| {
        eng.pin(base_fid, pinned_fid, None, valid_at)
            .map_err(|e| e.to_string())
    }) {
        Ok(fid) => {
            labels
                .lock()
                .expect("labels lock")
                .insert(fid, name.clone());
            (
                "200 OK",
                format!(
                    "{{\"ok\":true,\"frame\":\"{}\",\"label\":\"{}\",\"read_only\":true}}",
                    json_escape(&format!("{fid}")),
                    json_escape(&name)
                ),
            )
        }
        Err(e) => (
            "400 Bad Request",
            format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e)),
        ),
    }
}

fn run_merge_json(
    db: &ConcurrentAxiom<OsVfs>,
    labels: &FrameLabelMap,
    body: &str,
) -> (&'static str, String) {
    let obj = match parse_json_object(body) {
        Ok(o) => o,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let target_name = match parse_optional_string(&obj, "target", "main") {
        Ok(s) => s,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let source_name = match parse_required_string(&obj, "source") {
        Ok(s) => s,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let target_fid = resolve_studio_frame(&target_name, labels);
    let source_fid = resolve_studio_frame(&source_name, labels);
    match db.write(|eng| {
        eng.merge(
            target_fid,
            source_fid,
            Identity::from_label("actor:studio-ui"),
        )
        .map_err(|e| e.to_string())
    }) {
        Ok(report) => (
            "200 OK",
            format!(
                "{{\"ok\":true,\"imported\":{},\"resolutions\":{},\"coexisting_conflicts\":{}}}",
                report.imported_assertions.len(),
                report.resolution_assertions.len(),
                report.coexisting_conflicts.len()
            ),
        ),
        Err(e) => (
            "400 Bad Request",
            format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e)),
        ),
    }
}

fn run_retract_json(
    db: &ConcurrentAxiom<OsVfs>,
    labels: &FrameLabelMap,
    body: &str,
) -> (&'static str, String) {
    let obj = match parse_json_object(body) {
        Ok(o) => o,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let frame_name = match parse_optional_string(&obj, "frame", "main") {
        Ok(s) => s,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let aid_raw = match parse_required_string(&obj, "aid") {
        Ok(s) => s,
        Err(msg) => {
            return (
                "400 Bad Request",
                format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&msg)),
            );
        }
    };
    let frame_fid = resolve_studio_frame(&frame_name, labels);
    let target_aid = resolve_assertion_id_input(&aid_raw);
    let seq = APPEND_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let res = db.write(|eng| {
        let prior = eng
            .get_assertion(target_aid)
            .ok_or_else(|| format!("assertion not found: {aid_raw}"))?
            .clone();
        if !eng
            .is_active(frame_fid, target_aid)
            .map_err(|e| e.to_string())?
        {
            return Err(format!("assertion is not active in frame '{frame_name}'"));
        }
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut ts = eng.clock().tick(wall_ms);
        if ts <= prior.t_assert {
            ts = eng.clock().observe(prior.t_assert, wall_ms);
        }
        let ret_aid =
            AssertionId::from_label(&format!("studio:retract:{target_aid}:{nonce}:{seq}"));
        let mut builder = Assertion::builder(
            ret_aid,
            prior.kind,
            AssertionOp::Retract,
            ts,
            Identity::from_label("actor:studio-ui"),
        )
        .supersede(prior.aid);
        for (role, atom) in &prior.bindings {
            builder = builder.bind(*role, atom.clone());
        }
        let retract = builder.build().map_err(|e| e.to_string())?;
        eng.append(frame_fid, retract).map_err(|e| e.to_string())?;
        Ok::<_, String>(format!("{ret_aid}"))
    });
    match res {
        Ok(ret_aid) => (
            "200 OK",
            format!("{{\"ok\":true,\"aid\":\"{}\"}}", json_escape(&ret_aid)),
        ),
        Err(e) => (
            "400 Bad Request",
            format!("{{\"ok\":false,\"error\":\"{}\"}}", json_escape(&e)),
        ),
    }
}

fn run_compact_json(db: &ConcurrentAxiom<OsVfs>) -> (&'static str, String) {
    match db.write(|eng| eng.compact_segments()) {
        Ok(r) => (
            "200 OK",
            format!(
                concat!(
                    "{{\"ok\":true,\"segments_before\":{},\"segments_after\":{},",
                    "\"bytes_before\":{},\"bytes_after\":{},",
                    "\"assertions_retained\":{},\"blobs_reclaimed\":{}}}"
                ),
                r.segments_before,
                r.segments_after,
                r.bytes_before,
                r.bytes_after,
                r.assertions_retained,
                r.blobs_reclaimed,
            ),
        ),
        Err(e) => (
            "500 Internal Server Error",
            format!(
                "{{\"ok\":false,\"error\":\"{}\"}}",
                json_escape(&e.to_string())
            ),
        ),
    }
}

fn format_atom(atom: &Atom) -> String {
    match atom {
        Atom::Lit(Literal::Utf8(s)) => s.clone(),
        Atom::Lit(Literal::Int64(v)) => v.to_string(),
        Atom::Lit(Literal::UInt64(v)) => v.to_string(),
        Atom::Lit(Literal::Float64(v)) => {
            let x = v.get();
            if x.fract() == 0.0 {
                format!("{x:.1}")
            } else {
                format!("{x:.4}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            }
        }
        Atom::Lit(Literal::Bool(b)) => b.to_string(),
        Atom::Lit(Literal::Null) => "null".to_owned(),
        Atom::Ref(id) => format!("{id}"),
        other => format!("{other:?}"),
    }
}

fn write_json(writer: &mut TcpStream, status: &str, json: &str) -> Result<(), String> {
    write_response(
        writer,
        status,
        "application/json; charset=utf-8",
        json.as_bytes(),
    )
}

fn write_response(
    writer: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), String> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        body.len()
    );
    writer
        .write_all(header.as_bytes())
        .map_err(|e| e.to_string())?;
    if !body.is_empty() {
        writer.write_all(body).map_err(|e| e.to_string())?;
    }
    writer.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum JsonVal {
    Str(String),
    Num(String),
    Bool(bool),
    Null,
    Other,
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_root_object(&mut self) -> Result<BTreeMap<String, JsonVal>, String> {
        self.skip_ws();
        if self.peek() != Some(b'{') {
            return Err("expected JSON object".to_owned());
        }
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.skip_ws();
            if self.pos != self.bytes.len() {
                return Err("trailing characters after JSON object".to_owned());
            }
            return Ok(map);
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' after JSON object key".to_owned());
            }
            self.pos += 1;
            self.skip_ws();
            let val = self.parse_value(0)?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("expected ',' or '}' in JSON object".to_owned()),
            }
        }
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err("trailing characters after JSON object".to_owned());
        }
        Ok(map)
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, String> {
        if depth > 32 {
            return Err("JSON nesting depth exceeded".to_owned());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'"') => self.parse_string().map(JsonVal::Str),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonVal::Num),
            Some(b't') => self.parse_lit(b"true").map(|()| JsonVal::Bool(true)),
            Some(b'f') => self.parse_lit(b"false").map(|()| JsonVal::Bool(false)),
            Some(b'n') => self.parse_lit(b"null").map(|()| JsonVal::Null),
            Some(b'{') => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(JsonVal::Other);
                }
                loop {
                    self.skip_ws();
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        return Err("expected ':' in nested object".to_owned());
                    }
                    self.pos += 1;
                    let _ = self.parse_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(JsonVal::Other);
                        }
                        _ => return Err("malformed nested JSON object".to_owned()),
                    }
                }
            }
            Some(b'[') => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(JsonVal::Other);
                }
                loop {
                    let _ = self.parse_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(JsonVal::Other);
                        }
                        _ => return Err("malformed JSON array".to_owned()),
                    }
                }
            }
            _ => Err("unexpected token in JSON".to_owned()),
        }
    }

    fn parse_lit(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err("invalid JSON literal".to_owned())
        }
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let d_start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        if self.pos == d_start {
            return Err("invalid JSON number".to_owned());
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let f_start = self.pos;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
            if self.pos == f_start {
                return Err("invalid JSON fractional number".to_owned());
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let e_start = self.pos;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
            if self.pos == e_start {
                return Err("invalid JSON exponent".to_owned());
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid UTF-8 in JSON number".to_owned())?;
        Ok(raw.to_owned())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated \\u escape".to_owned())?;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid \\u escape".to_owned())?;
        let code =
            u16::from_str_radix(s, 16).map_err(|_| "invalid hex in \\u escape".to_owned())?;
        self.pos += 4;
        Ok(code)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected JSON string".to_owned());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unterminated escape sequence".to_owned())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err("missing low surrogate".to_owned());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate".to_owned());
                            }
                            let scalar = 0x10000
                                + (((u32::from(code) - 0xD800) << 10) | (u32::from(low) - 0xDC00));
                            let ch = char::from_u32(scalar)
                                .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired low surrogate".to_owned());
                        } else {
                            let ch = char::from_u32(u32::from(code))
                                .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("invalid JSON escape character".to_owned()),
                }
            } else if b < 0x20 {
                return Err("unescaped control character in JSON string".to_owned());
            } else if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let tail = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                let ch = tail
                    .chars()
                    .next()
                    .ok_or_else(|| "unterminated UTF-8 sequence".to_owned())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_owned())
    }
}

fn parse_json_object(input: &str) -> Result<BTreeMap<String, JsonVal>, String> {
    JsonParser::new(input).parse_root_object()
}

const STUDIO_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Axiom Studio</title>
  <style>
    :root {
      --bg: #0b0e14;
      --surface: #121722;
      --surface-2: #182030;
      --border: #253047;
      --text: #e6ecf5;
      --muted: #8f9bb3;
      --accent: #38bdf8;
      --accent-2: #818cf8;
      --ok: #34d399;
      --err: #fb7185;
      --mono: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
      --sans: system-ui, -apple-system, Segoe UI, Roboto, sans-serif;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      background: radial-gradient(circle at top right, #162038 0%, var(--bg) 52%);
      color: var(--text);
      font-family: var(--sans);
      min-height: 100vh;
    }
    .wrap { max-width: 1180px; margin: 0 auto; padding: 24px 20px 48px; }
    header {
      display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between;
      gap: 12px; margin-bottom: 20px; border-bottom: 1px solid var(--border); padding-bottom: 16px;
    }
    .brand h1 { margin: 0; font-size: 1.5rem; letter-spacing: -0.02em; }
    .brand p { margin: 4px 0 0; color: var(--muted); font-size: 0.9rem; }
    .badge {
      font-family: var(--mono); font-size: 0.78rem; padding: 4px 10px;
      border: 1px solid var(--border); border-radius: 999px; background: var(--surface);
      color: var(--accent);
    }
    .stats-grid {
      display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr));
      gap: 12px; margin-bottom: 20px;
    }
    .stat {
      background: var(--surface); border: 1px solid var(--border); border-radius: 12px;
      padding: 14px 16px;
    }
    .stat .label { font-size: 0.75rem; color: var(--muted); text-transform: uppercase; letter-spacing: 0.05em; }
    .stat .val { font-size: 1.45rem; font-weight: 700; margin-top: 6px; font-variant-numeric: tabular-nums; }
    .stat .sub { font-size: 0.78rem; color: var(--muted); margin-top: 4px; font-family: var(--mono); }
    .main-grid { display: grid; grid-template-columns: 1.65fr 1fr; gap: 16px; }
    @media (max-width: 900px) { .main-grid { grid-template-columns: 1fr; } }
    .card {
      background: var(--surface); border: 1px solid var(--border); border-radius: 14px;
      padding: 18px;
    }
    .card h2 { margin: 0 0 12px; font-size: 1.02rem; }
    .presets { display: flex; flex-wrap: wrap; gap: 8px; margin-bottom: 10px; }
    button {
      background: var(--surface-2); color: var(--text); border: 1px solid var(--border);
      border-radius: 8px; padding: 7px 12px; font-size: 0.84rem; cursor: pointer;
      transition: border-color 0.15s, background 0.15s;
    }
    button:hover { border-color: var(--accent); background: #1e2940; }
    button.primary {
      background: linear-gradient(135deg, var(--accent), var(--accent-2));
      border: none; color: #06101c; font-weight: 700;
    }
    button.primary:hover { filter: brightness(1.08); }
    textarea, input {
      width: 100%; background: #0d121c; color: var(--text);
      border: 1px solid var(--border); border-radius: 8px; padding: 10px 12px;
      font-family: var(--mono); font-size: 0.88rem; outline: none;
    }
    textarea:focus, input:focus { border-color: var(--accent); }
    textarea { min-height: 112px; resize: vertical; }
    .row-actions { display: flex; align-items: center; gap: 10px; margin-top: 10px; flex-wrap: wrap; }
    .banner {
      margin-top: 12px; padding: 10px 12px; border-radius: 8px; font-size: 0.86rem;
      display: none; font-family: var(--mono); white-space: pre-wrap; word-break: break-word;
    }
    .banner.err { display: block; background: rgba(251,113,133,0.12); border: 1px solid var(--err); color: #fecdd3; }
    .banner.ok { display: block; background: rgba(52,211,153,0.12); border: 1px solid var(--ok); color: #d1fae5; }
    .results-wrap { margin-top: 14px; overflow-x: auto; }
    table { width: 100%; border-collapse: collapse; font-family: var(--mono); font-size: 0.85rem; }
    th, td { text-align: left; padding: 8px 10px; border-bottom: 1px solid var(--border); }
    th { color: var(--accent); font-weight: 600; background: #0f1522; }
    pre.plan {
      margin: 0; padding: 12px; background: #0d121c; border: 1px solid var(--border);
      border-radius: 8px; font-family: var(--mono); font-size: 0.84rem; overflow-x: auto;
      color: #cbd5e1; white-space: pre-wrap;
    }
    .field { margin-bottom: 10px; }
    .field label { display: block; font-size: 0.78rem; color: var(--muted); margin-bottom: 4px; }
    .meta-line { font-family: var(--mono); font-size: 0.8rem; color: var(--muted); }
    .ops-divider { border-top: 1px solid var(--border); margin: 16px 0; }
    .status-pill {
      display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 0.76rem;
      font-weight: 600; text-transform: uppercase; letter-spacing: 0.03em;
    }
    .status-added { background: rgba(52,211,153,0.16); color: #6ee7b7; border: 1px solid #10b981; }
    .status-retracted, .status-removed { background: rgba(251,113,133,0.16); color: #fda4af; border: 1px solid #f43f5e; }
    .status-superseded { background: rgba(129,140,248,0.18); color: #c7d2fe; border: 1px solid #818cf8; }
    .inline-form { display: grid; grid-template-columns: repeat(auto-fit, minmax(120px, 1fr)); gap: 8px; margin-top: 10px; }
    .frame-list { margin-top: 8px; overflow-x: auto; }
  </style>
</head>
<body>
  <div class="wrap">
    <header>
      <div class="brand">
        <h1>Axiom Studio</h1>
        <p>Causal Hyper-Fabric Explorer &amp; AQL Workbench</p>
      </div>
      <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;">
        <span id="store-badge" class="badge">Connecting...</span>
        <button id="refresh-profile-btn" type="button">Refresh Stats</button>
      </div>
    </header>

    <section class="stats-grid" aria-label="Store profile and dual strata">
      <div class="stat">
        <div class="label">Total Assertions</div>
        <div id="st-total" class="val">-</div>
        <div id="st-gen" class="sub">index gen -</div>
      </div>
      <div class="stat">
        <div class="label">Hot Active Strata</div>
        <div id="st-hot" class="val" style="color:var(--ok);">-</div>
        <div class="sub">live causal frontier</div>
      </div>
      <div class="stat">
        <div class="label">Cold Historical</div>
        <div id="st-cold" class="val" style="color:var(--accent-2);">-</div>
        <div class="sub">superseded / history</div>
      </div>
      <div class="stat">
        <div class="label">Frames</div>
        <div id="st-frames" class="val">-</div>
        <div id="st-pinned" class="sub">pinned: -</div>
      </div>
      <div class="stat">
        <div class="label">Segments &amp; WAL</div>
        <div id="st-segs" class="val">-</div>
        <div id="st-wal" class="sub">unsealed: -</div>
      </div>
      <div class="stat">
        <div class="label">Buffer Pool</div>
        <div id="st-cache" class="val">-</div>
        <div id="st-cache-sub" class="sub">hits/misses</div>
      </div>
    </section>

    <main class="main-grid">
      <section class="card">
        <h2>AQL Query Workbench</h2>
        <div class="presets">
          <button type="button" data-preset="sales">Sales GROUP BY / AVG</button>
          <button type="button" data-preset="explain">EXPLAIN Plan</button>
          <button type="button" data-preset="cycle">Graph 3-Cycle</button>
          <button type="button" data-preset="reach">REACH BFS</button>
          <button type="button" data-preset="similar">HNSW SIMILAR</button>
          <button type="button" data-preset="diff">Branch DIFF</button>
          <button type="button" data-preset="invalid">Invalid AQL Test</button>
        </div>
        <textarea id="aql-input" aria-label="AQL Query">FIND ?d, COUNT(?s), SUM(?a), AVG(?a)
IN "main"
WHERE (kind: "sale", subject: ?s, dept: ?d, amount: ?a)
GROUP BY ?d
ORDER BY ?d ASC</textarea>
        <div class="row-actions">
          <button id="run-query-btn" class="primary" type="button">Run Query</button>
          <span id="query-meta" class="meta-line">Ready</span>
        </div>
        <div id="query-banner" class="banner" role="alert"></div>
        <div id="results-wrap" class="results-wrap"></div>

        <div class="ops-divider"></div>
        <h2>Frames &amp; Branching</h2>
        <div class="frame-list" id="frames-wrap"></div>
        <div class="inline-form">
          <input id="br-base" value="main" placeholder="Base frame" aria-label="Base frame" />
          <input id="br-name" placeholder="New branch / pin name" aria-label="New branch name" />
          <input id="br-valid-at" type="number" placeholder="valid_at (pin opt)" aria-label="Pin valid_at" />
        </div>
        <div class="row-actions">
          <button id="fork-btn" type="button">Fork Branch</button>
          <button id="pin-btn" type="button">Pin Snapshot</button>
          <button id="merge-btn" type="button">Merge -&gt; Main</button>
        </div>
        <div id="frame-banner" class="banner" role="status"></div>
      </section>

      <section class="card">
        <h2>Append Fact</h2>
        <form id="append-form">
          <div class="field">
            <label for="f-frame">Target Frame</label>
            <input id="f-frame" value="main" required />
          </div>
          <div class="field">
            <label for="f-kind">Kind</label>
            <input id="f-kind" value="sale" required />
          </div>
          <div class="field">
            <label for="f-subject">Subject Label</label>
            <input id="f-subject" value="studio-s1" required />
          </div>
          <div class="field">
            <label for="f-dept">Department / Role (dept)</label>
            <input id="f-dept" value="books" />
          </div>
          <div class="field">
            <label for="f-amount">Amount (int64)</label>
            <input id="f-amount" type="number" value="40" />
          </div>
          <div class="row-actions">
            <button id="append-btn" class="primary" type="submit">Append Fact</button>
          </div>
          <div id="append-banner" class="banner" role="status"></div>
        </form>

        <div class="ops-divider"></div>
        <h2>Retract Assertion</h2>
        <form id="retract-form">
          <div class="field">
            <label for="r-frame">Frame</label>
            <input id="r-frame" value="main" required />
          </div>
          <div class="field">
            <label for="r-aid">Assertion ID (label or hex)</label>
            <input id="r-aid" placeholder="demo-s1" required />
          </div>
          <div class="row-actions">
            <button id="retract-btn" type="submit">Retract</button>
          </div>
          <div id="retract-banner" class="banner" role="status"></div>
        </form>

        <div class="ops-divider"></div>
        <h2>Storage Maintenance</h2>
        <p class="meta-line" style="margin:0 0 10px;">
          Atomically merge sealed <code>.axseg</code> v2 segments and reclaim orphaned blobs.
        </p>
        <button id="compact-btn" type="button">Compact Segments</button>
        <div id="compact-banner" class="banner" role="status"></div>
      </section>
    </main>
  </div>

  <script>
    const PRESETS = {
      sales: `FIND ?d, COUNT(?s), SUM(?a), AVG(?a)\nIN "main"\nWHERE (kind: "sale", subject: ?s, dept: ?d, amount: ?a)\nGROUP BY ?d\nORDER BY ?d ASC`,
      explain: `EXPLAIN FIND ?d, COUNT(?s), AVG(?a)\nIN "main"\nWHERE (kind: "sale", subject: ?s, dept: ?d, amount: ?a)\nGROUP BY ?d`,
      cycle: `FIND ?a, ?b, ?c\nIN "main"\nWHERE\n  (kind: "rel:edge", parent: ?a, child: ?b),\n  (kind: "rel:edge", parent: ?b, child: ?c),\n  (kind: "rel:edge", parent: ?c, child: ?a)`,
      reach: `REACH("rel:edge", "parent", "child", "node-a" IN "main" MAX 4)`,
      similar: `SIMILAR [0.9, 0.2, 0.0, 0.0] TOP 4 IN "main" KIND "doc:emb" ROLE "vec" METRIC COSINE`,
      diff: `DIFF("main", "feature")`,
      invalid: `FIND ?d WHERE (kind: "sale", dept: ?d, amount: ?a) ORDER BY ?a`
    };

    function setBanner(id, kind, text) {
      const el = document.getElementById(id);
      if (!text) { el.className = "banner"; el.textContent = ""; return; }
      el.className = "banner " + kind;
      el.textContent = text;
    }

    async function loadProfile() {
      try {
        const res = await fetch("/api/profile");
        const p = await res.json();
        if (!p.ok) return;
        document.getElementById("store-badge").textContent = "v" + p.version + " · " + p.db_id.slice(0, 18);
        document.getElementById("st-total").textContent = p.total_assertions;
        document.getElementById("st-gen").textContent = "index gen " + p.index_generation;
        document.getElementById("st-hot").textContent = p.hot_active;
        document.getElementById("st-cold").textContent = p.cold_historical;
        document.getElementById("st-frames").textContent = p.live_frames;
        document.getElementById("st-pinned").textContent = "pinned: " + p.pinned_frames;
        document.getElementById("st-segs").textContent = p.segments;
        document.getElementById("st-wal").textContent = "unsealed: " + p.unsealed_wal;
        document.getElementById("st-cache").textContent = Math.round(p.cache_budget_bytes / 1024 / 1024) + " MiB";
        document.getElementById("st-cache-sub").textContent = p.cache_hits + " hits / " + p.cache_misses + " misses";
        await loadFrames();
      } catch (e) {
        document.getElementById("store-badge").textContent = "Offline";
      }
    }

    async function loadFrames() {
      const wrap = document.getElementById("frames-wrap");
      try {
        const res = await fetch("/api/frames");
        const data = await res.json();
        if (!data.ok) return;
        const table = document.createElement("table");
        const thead = document.createElement("thead");
        const hr = document.createElement("tr");
        for (const col of ["Frame", "Mode", "Active", "valid_at", "Actions"]) {
          const th = document.createElement("th");
          th.textContent = col;
          hr.appendChild(th);
        }
        thead.appendChild(hr);
        table.appendChild(thead);
        const tbody = document.createElement("tbody");
        for (const f of data.frames) {
          const tr = document.createElement("tr");
          const tdName = document.createElement("td");
          tdName.textContent = f.label;
          const tdMode = document.createElement("td");
          tdMode.textContent = f.read_only ? "pinned (RO)" : (f.is_main ? "main" : "branch");
          const tdCnt = document.createElement("td");
          tdCnt.textContent = String(f.active_count);
          const tdValid = document.createElement("td");
          tdValid.textContent = f.valid_at === null ? "live" : String(f.valid_at);
          const tdAct = document.createElement("td");
          if (!f.is_main) {
            const diffBtn = document.createElement("button");
            diffBtn.type = "button";
            diffBtn.textContent = "Diff vs main";
            diffBtn.addEventListener("click", () => {
              document.getElementById("aql-input").value = `DIFF("main", "${f.label}")`;
              runQuery();
            });
            tdAct.appendChild(diffBtn);
          } else {
            tdAct.textContent = "base";
          }
          tr.append(tdName, tdMode, tdCnt, tdValid, tdAct);
          tbody.appendChild(tr);
        }
        table.appendChild(tbody);
        wrap.innerHTML = "";
        wrap.appendChild(table);
      } catch (e) {
        wrap.textContent = String(e);
      }
    }

    function renderTable(wrap, columns, rows, isDiff) {
      const table = document.createElement("table");
      const thead = document.createElement("thead");
      const hr = document.createElement("tr");
      for (const col of columns) {
        const th = document.createElement("th");
        th.textContent = col;
        hr.appendChild(th);
      }
      thead.appendChild(hr);
      table.appendChild(thead);
      const tbody = document.createElement("tbody");
      for (const row of rows) {
        const tr = document.createElement("tr");
        row.forEach((cell, idx) => {
          const td = document.createElement("td");
          if (isDiff && idx === 0) {
            const span = document.createElement("span");
            span.className = "status-pill status-" + cell;
            span.textContent = cell;
            td.appendChild(span);
          } else {
            td.textContent = cell;
          }
          tr.appendChild(td);
        });
        tbody.appendChild(tr);
      }
      table.appendChild(tbody);
      wrap.innerHTML = "";
      wrap.appendChild(table);
    }

    async function runQuery() {
      const aql = document.getElementById("aql-input").value;
      const meta = document.getElementById("query-meta");
      const wrap = document.getElementById("results-wrap");
      setBanner("query-banner", "", "");
      meta.textContent = "Executing...";
      const t0 = performance.now();
      try {
        const res = await fetch("/api/query", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ aql })
        });
        const data = await res.json();
        const ms = (performance.now() - t0).toFixed(1);
        if (!data.ok) {
          wrap.innerHTML = "";
          meta.textContent = "Error (" + ms + " ms)";
          setBanner("query-banner", "err", data.error || "Query failed");
          return;
        }
        if (data.kind === "rows") {
          renderTable(wrap, data.columns, data.rows, false);
          meta.textContent = data.count + " row(s) in " + ms + " ms";
        } else if (data.kind === "diff") {
          const summary = document.createElement("pre");
          summary.className = "plan";
          summary.style.marginBottom = "10px";
          summary.textContent = data.text || "";
          wrap.innerHTML = "";
          wrap.appendChild(summary);
          if (Array.isArray(data.rows) && data.rows.length > 0) {
            const tblWrap = document.createElement("div");
            renderTable(tblWrap, data.columns, data.rows, true);
            wrap.appendChild(tblWrap);
          }
          meta.textContent = data.count + " delta row(s) in " + ms + " ms";
        } else {
          const pre = document.createElement("pre");
          pre.className = "plan";
          pre.textContent = data.text || "";
          wrap.innerHTML = "";
          wrap.appendChild(pre);
          meta.textContent = data.kind + " in " + ms + " ms";
        }
      } catch (e) {
        wrap.innerHTML = "";
        meta.textContent = "Network error";
        setBanner("query-banner", "err", String(e));
      }
    }

    document.querySelectorAll("[data-preset]").forEach(btn => {
      btn.addEventListener("click", () => {
        document.getElementById("aql-input").value = PRESETS[btn.dataset.preset];
        runQuery();
      });
    });
    document.getElementById("run-query-btn").addEventListener("click", runQuery);
    document.getElementById("refresh-profile-btn").addEventListener("click", loadProfile);

    document.getElementById("append-form").addEventListener("submit", async (ev) => {
      ev.preventDefault();
      setBanner("append-banner", "", "");
      const payload = {
        frame: document.getElementById("f-frame").value.trim(),
        kind: document.getElementById("f-kind").value.trim(),
        subject: document.getElementById("f-subject").value.trim(),
        dept: document.getElementById("f-dept").value.trim(),
        amount: document.getElementById("f-amount").value.trim()
      };
      try {
        const res = await fetch("/api/append", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload)
        });
        const data = await res.json();
        if (!data.ok) {
          setBanner("append-banner", "err", data.error || "Append failed");
          return;
        }
        setBanner("append-banner", "ok", "Appended " + data.aid);
        await loadProfile();
      } catch (e) {
        setBanner("append-banner", "err", String(e));
      }
    });

    document.getElementById("retract-form").addEventListener("submit", async (ev) => {
      ev.preventDefault();
      setBanner("retract-banner", "", "");
      const payload = {
        frame: document.getElementById("r-frame").value.trim(),
        aid: document.getElementById("r-aid").value.trim()
      };
      try {
        const res = await fetch("/api/retract", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload)
        });
        const data = await res.json();
        if (!data.ok) {
          setBanner("retract-banner", "err", data.error || "Retract failed");
          return;
        }
        setBanner("retract-banner", "ok", "Retracted via " + data.aid);
        await loadProfile();
      } catch (e) {
        setBanner("retract-banner", "err", String(e));
      }
    });

    document.getElementById("fork-btn").addEventListener("click", async () => {
      setBanner("frame-banner", "", "");
      const base = document.getElementById("br-base").value.trim() || "main";
      const name = document.getElementById("br-name").value.trim();
      try {
        const res = await fetch("/api/fork", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ base, name })
        });
        const data = await res.json();
        if (!data.ok) { setBanner("frame-banner", "err", data.error || "Fork failed"); return; }
        setBanner("frame-banner", "ok", `Forked '${data.label}' from '${base}'`);
        await loadProfile();
      } catch (e) { setBanner("frame-banner", "err", String(e)); }
    });

    document.getElementById("pin-btn").addEventListener("click", async () => {
      setBanner("frame-banner", "", "");
      const base = document.getElementById("br-base").value.trim() || "main";
      const name = document.getElementById("br-name").value.trim();
      const valid_at = document.getElementById("br-valid-at").value.trim();
      try {
        const res = await fetch("/api/pin", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ base, name, valid_at })
        });
        const data = await res.json();
        if (!data.ok) { setBanner("frame-banner", "err", data.error || "Pin failed"); return; }
        setBanner("frame-banner", "ok", `Pinned read-only snapshot '${data.label}'`);
        await loadProfile();
      } catch (e) { setBanner("frame-banner", "err", String(e)); }
    });

    document.getElementById("merge-btn").addEventListener("click", async () => {
      setBanner("frame-banner", "", "");
      const source = document.getElementById("br-name").value.trim() || "feature";
      try {
        const res = await fetch("/api/merge", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ target: "main", source })
        });
        const data = await res.json();
        if (!data.ok) { setBanner("frame-banner", "err", data.error || "Merge failed"); return; }
        setBanner("frame-banner", "ok", `Merged '${source}' -> main (${data.imported} imported, ${data.resolutions} resolutions, ${data.coexisting_conflicts} conflicts)`);
        await loadProfile();
      } catch (e) { setBanner("frame-banner", "err", String(e)); }
    });

    document.getElementById("compact-btn").addEventListener("click", async () => {
      setBanner("compact-banner", "", "");
      try {
        const res = await fetch("/api/compact", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: "{}"
        });
        const data = await res.json();
        if (!data.ok) {
          setBanner("compact-banner", "err", data.error || "Compaction failed");
          return;
        }
        setBanner(
          "compact-banner",
          "ok",
          `Compacted segments ${data.segments_before} -> ${data.segments_after} (${data.assertions_retained} assertions retained, ${data.blobs_reclaimed} blobs reclaimed)`
        );
        await loadProfile();
      } catch (e) {
        setBanner("compact-banner", "err", String(e));
      }
    });

    loadProfile();
    runQuery();
  </script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_parser_handles_nested_keys_escapes_surrogates_and_rejects_bad_input() {
        let body = r#"{"kind":"dept","dept":"books","nested":{"dept":"wrong"},"aql":"FIND ?d WHERE (kind: \"sale\")","emoji":"\uD83D\uDE00","amount":-15}"#;
        let obj = parse_json_object(body).unwrap();
        assert_eq!(obj.get("dept"), Some(&JsonVal::Str("books".to_owned())));
        assert_eq!(
            obj.get("aql"),
            Some(&JsonVal::Str(r#"FIND ?d WHERE (kind: "sale")"#.to_owned()))
        );
        assert_eq!(obj.get("emoji"), Some(&JsonVal::Str("😀".to_owned())));
        assert_eq!(obj.get("amount"), Some(&JsonVal::Num("-15".to_owned())));
        assert!(parse_json_object(r#"{"aql":123} trailing"#).is_err());
        assert!(parse_json_object("not-json").is_err());
        assert!(is_allowed_host(
            "127.0.0.1:7421",
            "127.0.0.1:7421".parse().unwrap()
        ));
        assert!(!is_allowed_host(
            "evil.example:7421",
            "127.0.0.1:7421".parse().unwrap()
        ));
        assert!(!is_allowed_origin(
            "https://evil.example",
            "127.0.0.1:7421".parse().unwrap()
        ));
    }

    #[test]
    fn studio_http_enforces_security_headers_csrf_json_and_exact_explain_rows() {
        let dir = std::env::temp_dir().join(format!(
            "axiom-studio-http-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let vfs = OsVfs::open(&dir).unwrap();
        let db = ConcurrentAxiom::open(vfs, EngineConfig::new(Identity::from_label("db:st-test")))
            .unwrap();
        seed_demo_if_empty(&db).unwrap();
        let labels: FrameLabelMap = Arc::new(Mutex::new(BTreeMap::new()));
        let main_fid = db.read(|eng| eng.main_frame());
        labels.lock().unwrap().insert(main_fid, "main".to_owned());
        register_known_label(&db, &labels, "feature");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let db_srv = db.clone();
        let labels_srv = Arc::clone(&labels);
        let dir_str = dir.to_string_lossy().into_owned();
        let srv = thread::spawn(move || {
            for _ in 0..14 {
                let (stream, _) = listener.accept().unwrap();
                let _ = handle_http(stream, &db_srv, &labels_srv, &dir_str, "db:st-test", addr);
            }
        });

        let send_raw = |raw: &str| -> String {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            s.flush().unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).unwrap();
            resp
        };

        // 1. DNS rebinding Host rejected (403).
        let r1 = send_raw("GET /api/profile HTTP/1.1\r\nHost: evil.example\r\n\r\n");
        assert!(r1.starts_with("HTTP/1.1 403"), "r1={r1}");

        // 2. Cross-origin POST rejected (403).
        let r2 = send_raw(&format!(
            "POST /api/compact HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
        ));
        assert!(r2.starts_with("HTTP/1.1 403"), "r2={r2}");

        // 3. POST without Content-Type: application/json rejected (415).
        let r3 = send_raw(&format!(
            "POST /api/compact HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\n\r\n"
        ));
        assert!(r3.starts_with("HTTP/1.1 415"), "r3={r3}");

        // 4. EXPLAIN reports exact est_rows=8 for kind='sale' (not total 12).
        let q_body = r#"{"aql":"EXPLAIN FIND ?d, COUNT(?s) IN \"main\" WHERE (kind: \"sale\", subject: ?s, dept: ?d) GROUP BY ?d"}"#;
        let r4 = send_raw(&format!(
            "POST /api/query HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{q_body}",
            q_body.len()
        ));
        assert!(r4.starts_with("HTTP/1.1 200"), "r4={r4}");
        assert!(r4.contains("est_rows=8"), "expected est_rows=8, got: {r4}");
        assert!(r4.contains("X-Content-Type-Options: nosniff"));
        assert!(r4.contains("X-Frame-Options: DENY"));

        // 5. Invalid amount rejected with 400 (never silently dropped).
        let bad_app = r#"{"kind":"sale","subject":"s-bad","dept":"books","amount":"abc"}"#;
        let r5 = send_raw(&format!(
            "POST /api/append HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{bad_app}",
            bad_app.len()
        ));
        assert!(r5.starts_with("HTTP/1.1 400"), "r5={r5}");

        // 6. Valid append where kind value equals another field name ("dept") preserves dept="books".
        let ok_app = r#"{"kind":"dept","subject":"s-ok","dept":"books","amount":40}"#;
        let r6 = send_raw(&format!(
            "POST /api/append HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{ok_app}",
            ok_app.len()
        ));
        assert!(r6.starts_with("HTTP/1.1 200"), "r6={r6}");

        // 7. Compact Segments succeeds with Origin + Content-Type: application/json.
        let r7 = send_raw(&format!(
            "POST /api/compact HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
        ));
        assert!(r7.starts_with("HTTP/1.1 200"), "r7={r7}");
        assert!(r7.contains("\"segments_after\":1"), "r7={r7}");

        // 8. GET /api/frames lists both main and demo feature branch.
        let r8 = send_raw(&format!("GET /api/frames HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
        assert!(r8.starts_with("HTTP/1.1 200"), "r8={r8}");
        assert!(r8.contains("\"label\":\"main\""), "r8={r8}");
        assert!(r8.contains("\"label\":\"feature\""), "r8={r8}");

        // 9. Structured DIFF("main", "feature") returns exact 2 added rows + 1 removed (from step 6 append on main).
        let diff_body = r#"{"aql":"DIFF(\"main\", \"feature\")"}"#;
        let r9 = send_raw(&format!(
            "POST /api/query HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{diff_body}",
            diff_body.len()
        ));
        assert!(r9.starts_with("HTTP/1.1 200"), "r9={r9}");
        assert!(r9.contains("\"kind\":\"diff\""), "r9={r9}");
        assert!(
            r9.contains("added=2 retracted=0 superseded=0 removed=1"),
            "r9={r9}"
        );
        assert!(r9.contains("\"count\":3"), "r9={r9}");
        assert!(r9.contains("[\"added\","), "r9={r9}");
        assert!(r9.contains("[\"removed\","), "r9={r9}");

        // 10. REACH BFS preset works over cyclic graph.
        let reach_body =
            r#"{"aql":"REACH(\"rel:edge\", \"parent\", \"child\", \"node-a\" IN \"main\" MAX 4)"}"#;
        let r10 = send_raw(&format!(
            "POST /api/query HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reach_body}",
            reach_body.len()
        ));
        assert!(r10.starts_with("HTTP/1.1 200"), "r10={r10}");
        assert!(r10.contains("\"count\":4"), "r10={r10}");

        // 11. HNSW SIMILAR preset returns matching embeddings.
        let sim_body = r#"{"aql":"SIMILAR [0.9, 0.2, 0.0, 0.0] TOP 2 IN \"main\" KIND \"doc:emb\" ROLE \"vec\" METRIC COSINE"}"#;
        let r11 = send_raw(&format!(
            "POST /api/query HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{sim_body}",
            sim_body.len()
        ));
        assert!(r11.starts_with("HTTP/1.1 200"), "r11={r11}");
        assert!(r11.contains("\"count\":2"), "r11={r11}");

        // 12. POST /api/fork creates a new branch.
        let fork_body = r#"{"base":"main","name":"exp1"}"#;
        let r12 = send_raw(&format!(
            "POST /api/fork HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{fork_body}",
            fork_body.len()
        ));
        assert!(r12.starts_with("HTTP/1.1 200"), "r12={r12}");

        // 13. POST /api/retract retracts demo-s1 on exp1 (without altering main).
        let ret_body = r#"{"frame":"exp1","aid":"demo-s1"}"#;
        let r13 = send_raw(&format!(
            "POST /api/retract HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{ret_body}",
            ret_body.len()
        ));
        assert!(r13.starts_with("HTTP/1.1 200"), "r13={r13}");

        // 14. POST /api/merge merges feature -> main cleanly.
        let merge_body = r#"{"target":"main","source":"feature"}"#;
        let r14 = send_raw(&format!(
            "POST /api/merge HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{merge_body}",
            merge_body.len()
        ));
        assert!(r14.starts_with("HTTP/1.1 200"), "r14={r14}");
        assert!(r14.contains("\"imported\":2"), "r14={r14}");

        srv.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
