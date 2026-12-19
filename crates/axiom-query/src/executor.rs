//! Unified `QueryEngine` executing all AQL statement forms against `AxiomEngine<V>`.

use axiom_core::{Assertion, Atom, FrameDiff, TimelineEntry};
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
