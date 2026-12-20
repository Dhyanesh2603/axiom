//! Unified `QueryEngine` executing all AQL statement forms against `AxiomEngine<V>`.

use std::collections::{BTreeSet, VecDeque};

use axiom_core::{Assertion, AssertionOp, Atom, FrameDiff, Literal, TimelineEntry};
use axiom_engine::AxiomEngine;
use axiom_storage::Vfs;

use crate::ast::ProjectionItem;
use crate::error::QueryError;
use crate::ir::{IrProjection, LogicalPlan, lower_to_ir};
use crate::parser::parse_aql;
use crate::planner::plan_query;
use crate::vectorized::{
    ColumnBatch, GroupedProjItem, evaluate_aggregates, evaluate_grouped_aggregates, sort_and_limit,
};
use crate::wcoj::execute_wcoj;

/// Result returned by [`QueryEngine::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryResult {
    Rows {
        columns: Vec<String>,
        rows: Vec<Vec<Atom>>,
    },
    Diff(FrameDiff),
    Assertions(Vec<Assertion>),
    Timeline(Vec<TimelineEntry>),
    Explain(String),
}

/// Stateless entry point executing AQL queries over any [`AxiomEngine<V>`].
pub struct QueryEngine;

impl QueryEngine {
    pub fn execute<V: Vfs>(engine: &AxiomEngine<V>, aql: &str) -> Result<QueryResult, QueryError> {
        let ast = parse_aql(aql)?;
        let ir = lower_to_ir(&ast)?;
        Self::execute_ir(engine, &ir)
    }

    pub fn explain<V: Vfs>(engine: &AxiomEngine<V>, aql: &str) -> Result<String, QueryError> {
        let ast = parse_aql(aql)?;
        let ir = lower_to_ir(&ast)?;
        let inner = match &ir {
            LogicalPlan::Explain(plan) => plan.as_ref(),
            other => other,
        };
        Self::explain_ir(engine, inner)
    }

    fn explain_ir<V: Vfs>(
        engine: &AxiomEngine<V>,
        plan: &LogicalPlan,
    ) -> Result<String, QueryError> {
        match plan {
            LogicalPlan::HypergraphQuery(q) => Ok(plan_query(engine, q)?.format_tree()),
            LogicalPlan::Diff { left, right } => Ok(format!("BitmapDiff({left}, {right})")),
            LogicalPlan::Lineage { assertion, frame } => {
                Ok(format!("CausalLineage({assertion} IN {frame})"))
            }
            LogicalPlan::Impact { assertion, frame } => {
                Ok(format!("CausalImpact({assertion} IN {frame})"))
            }
            LogicalPlan::Timeline { entity, frame } => {
                Ok(format!("TimelineScan({entity} IN {frame})"))
            }
            LogicalPlan::Similar {
                query_bits,
                top_k,
                frame,
                target,
                metric,
            } => {
                let scope = match target {
                    Some((k, r)) => format!("kind={k}, role={r}"),
                    None => "all_buckets".to_owned(),
                };
                Ok(format!(
                    "HnswVectorSearch(frame={frame}, {scope}, dim={}, top_k={top_k}, metric={metric:?})",
                    query_bits.len()
                ))
            }
            LogicalPlan::Reach {
                kind,
                parent_role,
                child_role,
                frame,
                max_depth,
                ..
            } => Ok(format!(
                "CycleSafeBfs(frame={frame}, kind={kind}, parent={parent_role}, child={child_role}, max_depth={max_depth})"
            )),
            LogicalPlan::Explain(inner) => Self::explain_ir(engine, inner),
        }
    }

    fn execute_ir<V: Vfs>(
        engine: &AxiomEngine<V>,
        ir: &LogicalPlan,
    ) -> Result<QueryResult, QueryError> {
        match ir {
            LogicalPlan::Explain(inner) => {
                Ok(QueryResult::Explain(Self::explain_ir(engine, inner)?))
            }
            LogicalPlan::Diff { left, right } => Ok(QueryResult::Diff(engine.diff(*left, *right)?)),
            LogicalPlan::Lineage { assertion, frame } => Ok(QueryResult::Assertions(
                engine
                    .trace_lineage(*frame, *assertion)?
                    .into_iter()
                    .cloned()
                    .collect(),
            )),
            LogicalPlan::Impact { assertion, frame } => Ok(QueryResult::Assertions(
                engine
                    .trace_impact(*frame, *assertion)?
                    .into_iter()
                    .cloned()
                    .collect(),
            )),
            LogicalPlan::Timeline { entity, frame } => Ok(QueryResult::Timeline(
                engine.project_timeline(*frame, *entity)?,
            )),
            LogicalPlan::Similar {
                query_bits,
                top_k,
                frame,
                target,
                metric,
            } => {
                let query_vec: Vec<f32> = query_bits.iter().map(|&b| f32::from_bits(b)).collect();
                let matches = match target {
                    Some((kind, role)) => {
                        engine.project_nearest(*frame, *kind, *role, &query_vec, *top_k, *metric)?
                    }
                    None => engine.project_nearest_any(*frame, &query_vec, *top_k, *metric)?,
                };
                let rows = matches
                    .into_iter()
                    .map(|m| {
                        vec![
                            Atom::Ref(m.aid.as_identity()),
                            m.entity.map(Atom::Ref).unwrap_or(Atom::Lit(Literal::Null)),
                            Atom::float64(f64::from(m.score)),
                        ]
                    })
                    .collect();
                Ok(QueryResult::Rows {
                    columns: vec!["aid".to_owned(), "entity".to_owned(), "score".to_owned()],
                    rows,
                })
            }
            LogicalPlan::Reach {
                kind,
                parent_role,
                child_role,
                start,
                frame,
                max_depth,
            } => {
                let mut visited: BTreeSet<Atom> = BTreeSet::new();
                let mut queue: VecDeque<(Atom, usize)> = VecDeque::new();
                let mut discovered: Vec<(usize, Atom)> = Vec::new();
                visited.insert(start.clone());
                queue.push_back((start.clone(), 0));
                discovered.push((0, start.clone()));

                while let Some((node, depth)) = queue.pop_front() {
                    if depth >= *max_depth {
                        continue;
                    }
                    let edges = engine.project_hypergraph(*frame, *parent_role, &node)?;
                    for edge in edges {
                        if edge.kind != *kind || edge.op != AssertionOp::Assert {
                            continue;
                        }
                        if let Some(child) = edge.bindings.get(child_role)
                            && visited.insert(child.clone())
                        {
                            let next_depth = depth + 1;
                            discovered.push((next_depth, child.clone()));
                            queue.push_back((child.clone(), next_depth));
                        }
                    }
                }
                discovered.sort();
                let rows = discovered
                    .into_iter()
                    .map(|(depth, node)| vec![node, Atom::uint64(depth as u64)])
                    .collect();
                Ok(QueryResult::Rows {
                    columns: vec!["node".to_owned(), "depth".to_owned()],
                    rows,
                })
            }
            LogicalPlan::HypergraphQuery(q) => {
                let plan = plan_query(engine, q)?;
                let raw_rows = execute_wcoj(engine, q, &plan.var_order, &plan.pushed_filters)?;
                let mut batches = ColumnBatch::from_rows(&plan.var_order, &raw_rows);
                for batch in &mut batches {
                    for f in &plan.post_filters {
                        batch.apply_filter(f);
                    }
                }

                match &q.projection {
                    IrProjection::Vars(vars) => {
                        let proj_indices: Vec<usize> = vars
                            .iter()
                            .map(|name| {
                                plan.var_order
                                    .iter()
                                    .position(|v| v == name)
                                    .expect("validated projection var present")
                            })
                            .collect();
                        let mut rows = Vec::new();
                        for batch in &batches {
                            rows.extend(batch.project_rows(&proj_indices));
                        }
                        sort_and_limit(&mut rows, vars, q.order_by.as_ref(), q.limit);
                        Ok(QueryResult::Rows {
                            columns: vars.clone(),
                            rows,
                        })
                    }
                    IrProjection::Aggregates(aggs) => {
                        let columns: Vec<String> =
                            aggs.iter().map(|(f, v)| format!("{f:?}({v})")).collect();
                        let agg_indices: Vec<_> = aggs
                            .iter()
                            .map(|(f, name)| {
                                (
                                    *f,
                                    plan.var_order
                                        .iter()
                                        .position(|v| v == name)
                                        .expect("validated aggregate var present"),
                                )
                            })
                            .collect();
                        let agg_row = evaluate_aggregates(&batches, &agg_indices);
                        Ok(QueryResult::Rows {
                            columns,
                            rows: vec![agg_row],
                        })
                    }
                    IrProjection::Grouped { group_vars, items } => {
                        let group_indices: Vec<usize> = group_vars
                            .iter()
                            .map(|name| {
                                plan.var_order
                                    .iter()
                                    .position(|v| v == name)
                                    .expect("validated group var present")
                            })
                            .collect();
                        let mut columns = Vec::with_capacity(items.len());
                        let mut proj_items = Vec::with_capacity(items.len());
                        for item in items {
                            match item {
                                ProjectionItem::Var(v) => {
                                    columns.push(v.clone());
                                    let k_idx = group_vars
                                        .iter()
                                        .position(|g| g == v)
                                        .expect("validated group key var");
                                    proj_items.push(GroupedProjItem::GroupKey(k_idx));
                                }
                                ProjectionItem::Agg { func, var } => {
                                    columns.push(format!("{func:?}({var})"));
                                    let c_idx = plan
                                        .var_order
                                        .iter()
                                        .position(|v| v == var)
                                        .expect("validated aggregate var present");
                                    proj_items.push(GroupedProjItem::Agg(*func, c_idx));
                                }
                            }
                        }
                        let mut rows =
                            evaluate_grouped_aggregates(&batches, &group_indices, &proj_items);
                        sort_and_limit(&mut rows, &columns, q.order_by.as_ref(), q.limit);
                        Ok(QueryResult::Rows { columns, rows })
                    }
                }
            }
        }
    }
}

/// Structured assertion-level entry produced when expanding a [`FrameDiff`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub status: &'static str,
    pub aid: axiom_core::AssertionId,
    pub kind: axiom_core::KindId,
    pub op: AssertionOp,
    pub t_valid_start: i64,
    pub t_valid_end: i64,
    pub binding_count: usize,
    pub summary: String,
}

/// Expands a [`FrameDiff`] into deterministic assertion-level [`DiffRow`] entries
/// (added, retracted, superseded, removed_from_right_view) for CLI, REPL, TCP, and Studio.
pub fn describe_frame_diff<V: Vfs>(engine: &AxiomEngine<V>, diff: &FrameDiff) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    let sections: [(&'static str, &[axiom_core::AssertionId]); 4] = [
        ("added", &diff.added),
        ("retracted", &diff.retracted),
        ("superseded", &diff.superseded),
        ("removed", &diff.removed_from_right_view),
    ];
    for (status, aids) in sections {
        for &aid in aids {
            if let Some(a) = engine.get_assertion(aid) {
                let summary = a
                    .bindings
                    .values()
                    .take(4)
                    .map(format_atom_summary)
                    .collect::<Vec<_>>()
                    .join(", ");
                rows.push(DiffRow {
                    status,
                    aid,
                    kind: a.kind,
                    op: a.op,
                    t_valid_start: a.t_valid.start(),
                    t_valid_end: a.t_valid.end(),
                    binding_count: a.bindings.len(),
                    summary,
                });
            } else {
                rows.push(DiffRow {
                    status,
                    aid,
                    kind: axiom_core::KindId::from_label("unknown"),
                    op: AssertionOp::Assert,
                    t_valid_start: 0,
                    t_valid_end: 0,
                    binding_count: 0,
                    summary: String::new(),
                });
            }
        }
    }
    rows
}

fn format_atom_summary(atom: &Atom) -> String {
    match atom {
        Atom::Ref(id) => format!("@{id}"),
        Atom::Lit(Literal::Null) => "null".to_owned(),
        Atom::Lit(Literal::Bool(b)) => b.to_string(),
        Atom::Lit(Literal::Int64(v)) => v.to_string(),
        Atom::Lit(Literal::UInt64(v)) => format!("{v}u"),
        Atom::Lit(Literal::Float64(v)) => format!("{}", v.get()),
        Atom::Lit(Literal::Decimal128(v)) => format!("{v}d"),
        Atom::Lit(Literal::Timestamp(v)) => format!("ts({v})"),
        Atom::Lit(Literal::Utf8(s)) => {
            if s.len() > 32 {
                let end = s
                    .char_indices()
                    .map(|(i, _)| i)
                    .take_while(|&i| i <= 32)
                    .last()
                    .unwrap_or(0);
                format!("\"{}...\"", &s[..end])
            } else {
                format!("\"{s}\"")
            }
        }
        Atom::Lit(Literal::Bytes(b)) => format!("bytes[{}]", b.len()),
        Atom::Lit(Literal::VecF32(v)) => format!("vec[d={}]", v.len()),
        Atom::Lit(Literal::BlobRef { byte_len, .. }) => format!("blob[{byte_len}B]"),
    }
}
