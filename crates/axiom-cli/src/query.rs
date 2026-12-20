//! `axiom query <dir> "<AQL>" [--db-id <label>]` — executes AQL against a real on-disk store.

use std::path::Path;

use axiom_core::Identity;
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_query::{QueryEngine, QueryResult, describe_frame_diff};
use axiom_storage::{OsVfs, load_latest_manifest};

pub fn run_query(dir: &str, aql: &str, db_id_label: Option<&str>) -> Result<(), String> {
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
    let engine = AxiomEngine::open_readonly(vfs, EngineConfig::new(db_id))
        .map_err(|e| format!("open engine: {e}"))?;
    let result = QueryEngine::execute(&engine, aql).map_err(|e| format!("query failed: {e}"))?;

    match result {
        QueryResult::Rows { columns, rows } => {
            println!("{}", columns.join(" | "));
            for row in &rows {
                let cells: Vec<String> = row.iter().map(|a| format!("{a:?}")).collect();
                println!("{}", cells.join(" | "));
            }
            println!("({} row(s))", rows.len());
        }
        QueryResult::Diff(diff) => {
            println!(
                "DIFF({} -> {}): added={} retracted={} superseded={} removed={}",
                diff.left,
                diff.right,
                diff.added.len(),
                diff.retracted.len(),
                diff.superseded.len(),
                diff.removed_from_right_view.len()
            );
            let rows = describe_frame_diff(&engine, &diff);
            if !rows.is_empty() {
                println!("status | aid | kind | op | valid | summary");
                for r in &rows {
                    println!(
                        "{} | {} | {} | {:?} | [{}..{}) | {}",
                        r.status, r.aid, r.kind, r.op, r.t_valid_start, r.t_valid_end, r.summary
                    );
                }
            }
        }
        QueryResult::Assertions(items) => {
            for a in &items {
                println!("{} kind={} op={:?} t={}", a.aid, a.kind, a.op, a.t_assert);
            }
            println!("({} assertion(s))", items.len());
        }
        QueryResult::Timeline(entries) => {
            for e in &entries {
                println!(
                    "{} active={} t={} kind={} op={:?}",
                    e.assertion.aid,
                    e.active_in_frame,
                    e.assertion.t_assert,
                    e.assertion.kind,
                    e.assertion.op
                );
            }
            println!("({} timeline entry(s))", entries.len());
        }
        QueryResult::Explain(plan) => {
            println!("{plan}");
        }
    }
    Ok(())
}
