//! `axiom repl <dir> [--db-id <label>]` — interactive & piped AQL REPL.

use std::io::{self, BufRead, Write};
use std::path::Path;

use axiom_core::Identity;
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_query::{QueryEngine, QueryResult, describe_frame_diff};
use axiom_storage::{OsVfs, load_latest_manifest};

pub fn run_repl(dir: &str, db_id_label: Option<&str>) -> Result<(), String> {
    if !Path::new(dir).is_dir() {
        return Err(format!("directory not found: '{dir}'"));
    }
    let vfs = OsVfs::open(dir).map_err(|e| format!("open dir '{dir}': {e}"))?;
    let manifest = load_latest_manifest(&vfs)
        .map_err(|e| format!("read manifest: {e}"))?
        .ok_or_else(|| format!("no valid manifest found in '{dir}'"))?;
    let db_id = match db_id_label {
        Some(label) => {
            let expected = Identity::from_label(label);
            if manifest.db_id != expected {
                return Err(format!(
                    "db_id mismatch: expected {expected}, found {}",
                    manifest.db_id
                ));
            }
            expected
        }
        None => manifest.db_id,
    };
    let mut engine = AxiomEngine::open(vfs, EngineConfig::new(db_id))
        .map_err(|e| format!("open engine: {e}"))?;

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    writeln!(stdout, "Axiom REPL v{} ({dir})", env!("CARGO_PKG_VERSION"))
        .map_err(|e| e.to_string())?;
    writeln!(
        stdout,
        "Type AQL queries or .help / .frames / .profile / .compact / .quit"
    )
    .map_err(|e| e.to_string())?;

    for line in stdin.lock().lines() {
        let line = line.map_err(|e| format!("read stdin: {e}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match trimmed {
            ".quit" | ".exit" => break,
            ".help" => {
                writeln!(
                    stdout,
                    "Commands: .help .frames .profile .compact .quit | <AQL>"
                )
                .map_err(|e| e.to_string())?;
            }
            ".frames" => {
                let ds = engine.dual_strata_stats();
                writeln!(
                    stdout,
                    "live_frames={} pinned_frames={}",
                    ds.live_frames, ds.pinned_frames
                )
                .map_err(|e| e.to_string())?;
            }
            ".profile" => {
                let ds = engine.dual_strata_stats();
                let cs = engine.cache_stats();
                writeln!(
                    stdout,
                    "assertions={} (hot={}, cold={}) segments={} vectors={} cache_hits={} cache_misses={}",
                    ds.total_assertions,
                    ds.hot_active_assertions,
                    ds.cold_historical_assertions,
                    engine.segment_count(),
                    engine.index().vector.len(),
                    cs.hits,
                    cs.misses
                )
                .map_err(|e| e.to_string())?;
            }
            ".compact" => match engine.compact_segments() {
                Ok(r) => {
                    writeln!(
                        stdout,
                        "compacted {} -> {} segments ({} -> {} bytes, {} retained, {} blobs reclaimed)",
                        r.segments_before,
                        r.segments_after,
                        r.bytes_before,
                        r.bytes_after,
                        r.assertions_retained,
                        r.blobs_reclaimed
                    )
                    .map_err(|e| e.to_string())?;
                }
                Err(e) => {
                    writeln!(stdout, "error: {e}").map_err(|e| e.to_string())?;
                }
            },
            aql => match QueryEngine::execute(&engine, aql) {
                Ok(QueryResult::Rows { columns, rows }) => {
                    writeln!(stdout, "{}", columns.join(" | ")).map_err(|e| e.to_string())?;
                    for row in &rows {
                        let cells: Vec<String> = row.iter().map(|a| format!("{a:?}")).collect();
                        writeln!(stdout, "{}", cells.join(" | ")).map_err(|e| e.to_string())?;
                    }
                    writeln!(stdout, "({} row(s))", rows.len()).map_err(|e| e.to_string())?;
                }
                Ok(QueryResult::Diff(d)) => {
                    writeln!(
                        stdout,
                        "added={} retracted={} superseded={} removed={}",
                        d.added.len(),
                        d.retracted.len(),
                        d.superseded.len(),
                        d.removed_from_right_view.len()
                    )
                    .map_err(|e| e.to_string())?;
                    for r in describe_frame_diff(&engine, &d) {
                        writeln!(
                            stdout,
                            "  {} | {} | {} | {:?} | {}",
                            r.status, r.aid, r.kind, r.op, r.summary
                        )
                        .map_err(|e| e.to_string())?;
                    }
                }
                Ok(QueryResult::Assertions(a)) => {
                    writeln!(stdout, "{} assertion(s)", a.len()).map_err(|e| e.to_string())?;
                }
                Ok(QueryResult::Timeline(t)) => {
                    writeln!(stdout, "{} timeline entry(s)", t.len()).map_err(|e| e.to_string())?;
                }
                Ok(QueryResult::Explain(p)) => {
                    writeln!(stdout, "{p}").map_err(|e| e.to_string())?;
                }
                Err(e) => {
                    writeln!(stdout, "error: {e}").map_err(|e| e.to_string())?;
                }
            },
        }
        let _ = stdout.flush();
    }
    Ok(())
}
