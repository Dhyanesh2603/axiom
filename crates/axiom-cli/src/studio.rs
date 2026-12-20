//! `axiom studio <dir> [--addr 127.0.0.1:7421] [--db-id <label>] [--demo]`
//! Zero-dependency HTTP/1.1 + dark-mode web UI for interactively exploring Axiom stores.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axiom_concurrency::ConcurrentAxiom;
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, Identity, KindId, Literal, RoleId, SlotKeySpec,
};
use axiom_engine::EngineConfig;
use axiom_query::{QueryEngine, QueryResult};
use axiom_storage::{OsVfs, load_latest_manifest};

const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
static APPEND_SEQ: AtomicU64 = AtomicU64::new(1);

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

    if demo {
        seed_demo_if_empty(&db)?;
    }

    let listener = TcpListener::bind(addr).map_err(|e| format!("bind '{addr}': {e}"))?;
    let bound = listener
        .local_addr()
        .map_err(|e| format!("local_addr: {e}"))?;
    println!("Axiom Studio listening on http://{bound} (dir={dir}, db_id={db_id})");
    if demo {
        println!("Demo dataset enabled (sales + cyclic graph seeded if store was empty).");
    }
    println!("Press Ctrl+C to stop.");

    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let db_c = db.clone();
        let dir_c = dir.to_owned();
        let db_id_str = format!("{db_id}");
        thread::spawn(move || {
            let _ = handle_http(stream, &db_c, &dir_c, &db_id_str);
        });
    }
    Ok(())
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
        Ok(())
    })
}

fn handle_http(
    stream: TcpStream,
    db: &ConcurrentAxiom<OsVfs>,
    dir: &str,
    db_id_str: &str,
) -> Result<(), String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut writer = stream;

    let mut request_line = String::new();
    if reader
        .read_line(&mut request_line)
        .map_err(|e| e.to_string())?
        == 0
    {
        return Ok(());
    }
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

    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = v.trim().parse::<usize>().unwrap_or(0);
        }
    }
    if content_length > MAX_HTTP_BODY_BYTES {
        return write_json(
            &mut writer,
            "413 Payload Too Large",
            r#"{"ok":false,"error":"request body exceeds 1 MiB limit"}"#,
        );
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).map_err(|e| e.to_string())?;
    }
    let body_str = String::from_utf8_lossy(&body);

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
        ("POST", "/api/query") => {
            let aql =
                extract_json_string(&body_str, "aql").unwrap_or_else(|| body_str.trim().to_owned());
            let (status, json) = run_query_json(db, &aql);
            write_json(&mut writer, status, &json)
        }
        ("POST", "/api/append") => {
            let (status, json) = run_append_json(db, &body_str);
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

fn run_query_json(db: &ConcurrentAxiom<OsVfs>, aql: &str) -> (&'static str, String) {
    if aql.trim().is_empty() {
        return (
            "400 Bad Request",
            r#"{"ok":false,"error":"AQL query cannot be empty"}"#.to_owned(),
        );
    }
    match db.read(|eng| QueryEngine::execute(eng, aql)) {
        Ok(QueryResult::Rows { columns, rows }) => {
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
            (
                "200 OK",
                format!(
                    "{{\"ok\":true,\"kind\":\"rows\",\"columns\":[{cols_json}],\"rows\":[{rows_json}],\"count\":{}}}",
                    rows.len()
                ),
            )
        }
        Ok(QueryResult::Explain(plan)) => (
            "200 OK",
            format!(
                "{{\"ok\":true,\"kind\":\"explain\",\"text\":\"{}\"}}",
                json_escape(&plan)
            ),
        ),
        Ok(QueryResult::Diff(diff)) => {
            let text = format!(
                "DIFF({} -> {}): added={} retracted={} superseded={} removed={}",
                diff.left,
                diff.right,
                diff.added.len(),
                diff.retracted.len(),
                diff.superseded.len(),
                diff.removed_from_right_view.len()
            );
            (
                "200 OK",
                format!(
                    "{{\"ok\":true,\"kind\":\"diff\",\"text\":\"{}\"}}",
                    json_escape(&text)
                ),
            )
        }
        Ok(QueryResult::Assertions(items)) => {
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
            (
                "200 OK",
                format!(
                    "{{\"ok\":true,\"kind\":\"rows\",\"columns\":[\"aid\",\"kind\",\"op\",\"t_assert\"],\"rows\":[{rows_json}],\"count\":{}}}",
                    items.len()
                ),
            )
        }
        Ok(QueryResult::Timeline(entries)) => {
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
            (
                "200 OK",
                format!(
                    "{{\"ok\":true,\"kind\":\"rows\",\"columns\":[\"aid\",\"active\",\"t_assert\",\"kind\",\"op\"],\"rows\":[{rows_json}],\"count\":{}}}",
                    entries.len()
                ),
            )
        }
        Err(e) => (
            "400 Bad Request",
            format!(
                "{{\"ok\":false,\"error\":\"{}\"}}",
                json_escape(&e.to_string())
            ),
        ),
    }
}

fn run_append_json(db: &ConcurrentAxiom<OsVfs>, body: &str) -> (&'static str, String) {
    let kind_label = extract_json_string(body, "kind")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "sale".to_owned());
    let subject = extract_json_string(body, "subject")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let seq = APPEND_SEQ.fetch_add(1, Ordering::Relaxed);
            format!("item-{seq}")
        });
    let dept = extract_json_string(body, "dept").unwrap_or_default();
    let amount_opt = extract_json_i64(body, "amount");
    let value_str = extract_json_string(body, "value").unwrap_or_default();

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = APPEND_SEQ.fetch_add(1, Ordering::Relaxed);
    let aid_label = format!("studio:{kind_label}:{subject}:{nonce}:{seq}");

    let res = db.write(|eng| {
        let main = eng.main_frame();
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
        eng.append(main, assertion).map_err(|e| e.to_string())?;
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
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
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

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = json[idx + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let mut chars = rest[1..].chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        hex.push(chars.next()?);
                    }
                    if let Ok(code) = u32::from_str_radix(&hex, 16)
                        && let Some(ch) = char::from_u32(code)
                    {
                        out.push(ch);
                    }
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn extract_json_i64(json: &str, key: &str) -> Option<i64> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = json[idx + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        return stripped[..end].trim().parse::<i64>().ok();
    }
    let token_len = rest
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'-')
        .count();
    if token_len == 0 {
        return None;
    }
    rest[..token_len].parse::<i64>().ok()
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
      </section>

      <section class="card">
        <h2>Append Fact to Main</h2>
        <form id="append-form">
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
      } catch (e) {
        document.getElementById("store-badge").textContent = "Offline";
      }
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
          const table = document.createElement("table");
          const thead = document.createElement("thead");
          const hr = document.createElement("tr");
          for (const col of data.columns) {
            const th = document.createElement("th");
            th.textContent = col;
            hr.appendChild(th);
          }
          thead.appendChild(hr);
          table.appendChild(thead);
          const tbody = document.createElement("tbody");
          for (const row of data.rows) {
            const tr = document.createElement("tr");
            for (const cell of row) {
              const td = document.createElement("td");
              td.textContent = cell;
              tr.appendChild(td);
            }
            tbody.appendChild(tr);
          }
          table.appendChild(tbody);
          wrap.innerHTML = "";
          wrap.appendChild(table);
          meta.textContent = data.count + " row(s) in " + ms + " ms";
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

    document.getElementById("compact-btn").addEventListener("click", async () => {
      setBanner("compact-banner", "", "");
      try {
        const res = await fetch("/api/compact", { method: "POST" });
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
    fn json_helpers_parse_escaped_strings_and_integers() {
        let body = r#"{"aql":"FIND ?d WHERE (kind: \"sale\")","amount":42}"#;
        assert_eq!(
            extract_json_string(body, "aql").as_deref(),
            Some(r#"FIND ?d WHERE (kind: "sale")"#)
        );
        assert_eq!(extract_json_i64(body, "amount"), Some(42));
        assert_eq!(extract_json_i64(r#"{"amount":"-15"}"#, "amount"), Some(-15));
    }
}
