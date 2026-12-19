//! Cost-based physical query planner and `EXPLAIN` plan formatting.

use axiom_core::{Atom, RoleId};
use axiom_engine::AxiomEngine;
use axiom_storage::Vfs;

use crate::ast::OrderBySpec;
use crate::error::QueryError;
use crate::ir::{IrFilter, IrHypergraphQuery, IrProjection};
use crate::stats::{PatternStats, estimate_query_stats};

/// Chosen physical access/join operator for a [`PhysicalPlan`].
#[derive(Debug, Clone, PartialEq)]
pub enum PhysicalOp {
    IncidenceProbe {
        pattern_idx: usize,
        role: RoleId,
        constant: Atom,
        estimated_rows: usize,
    },
    ArchetypeVectorScan {
        pattern_idx: usize,
        estimated_rows: usize,
    },
    WcojLeapfrog {
        var_order: Vec<String>,
        pattern_count: usize,
        estimated_cost: f64,
    },
}

/// Complete physical execution plan produced by [`plan_query`].
#[derive(Debug, Clone)]
pub struct PhysicalPlan {
    pub root_op: PhysicalOp,
    pub var_order: Vec<String>,
    pub pattern_stats: Vec<PatternStats>,
    pub pushed_filters: Vec<IrFilter>,
    pub post_filters: Vec<IrFilter>,
    pub projection: IrProjection,
    pub order_by: Option<OrderBySpec>,
    pub limit: Option<usize>,
}

impl PhysicalPlan {
    /// Formats a human-readable execution plan tree for `EXPLAIN`.
    pub fn format_tree(&self) -> String {
        let mut lines = Vec::new();
        if let Some(limit) = self.limit {
            lines.push(format!("Limit({limit})"));
        }
        if let Some(ord) = &self.order_by {
            let dir = if ord.descending { "DESC" } else { "ASC" };
            lines.push(format!("Sort(?{} {dir})", ord.var));
        }
        match &self.projection {
            IrProjection::Vars(vars) => {
                let list: Vec<String> = vars.iter().map(|v| format!("?{v}")).collect();
                lines.push(format!("Project({})", list.join(", ")));
            }
            IrProjection::Aggregates(aggs) => {
                let list: Vec<String> = aggs.iter().map(|(f, v)| format!("{f:?}(?{v})")).collect();
                lines.push(format!("VectorizedAggregate({})", list.join(", ")));
            }
            IrProjection::Grouped { group_vars, items } => {
                let g: Vec<String> = group_vars.iter().map(|v| format!("?{v}")).collect();
                lines.push(format!(
                    "GroupedAggregate(by=[{}], {} items)",
                    g.join(", "),
                    items.len()
                ));
            }
        }
        if !self.post_filters.is_empty() {
            lines.push(format!(
                "VectorizedFilter({} predicate(s))",
                self.post_filters.len()
            ));
        }
        match &self.root_op {
            PhysicalOp::IncidenceProbe {
                pattern_idx,
                role,
                constant,
                estimated_rows,
            } => {
                lines.push(format!(
                    "IncidenceProbe(pattern={pattern_idx}, role={role}, const={constant:?}, est_rows={estimated_rows})"
                ));
            }
            PhysicalOp::ArchetypeVectorScan {
                pattern_idx,
                estimated_rows,
            } => {
                lines.push(format!(
                    "ArchetypeVectorScan(pattern={pattern_idx}, est_rows={estimated_rows})"
                ));
            }
            PhysicalOp::WcojLeapfrog {
                var_order,
                pattern_count,
                estimated_cost,
            } => {
                let vars: Vec<String> = var_order.iter().map(|v| format!("?{v}")).collect();
                lines.push(format!(
                    "WcojLeapfrog(patterns={pattern_count}, var_order=[{}], est_cost={estimated_cost:.1})",
                    vars.join(", ")
                ));
            }
        }
        if !self.pushed_filters.is_empty() {
            lines.push(format!(
                "  FilterPushdown({} local predicate(s))",
                self.pushed_filters.len()
            ));
        }
        for st in &self.pattern_stats {
            lines.push(format!(
                "  Pattern[{}] kind='{}' est_rows={}",
                st.pattern_idx, st.kind_label, st.estimated_rows
            ));
        }
        lines.join("\n")
    }
}

/// Builds a cost-based [`PhysicalPlan`] for `query` using live statistics from `engine`.
pub fn plan_query<V: Vfs>(
    engine: &AxiomEngine<V>,
    query: &IrHypergraphQuery,
) -> Result<PhysicalPlan, QueryError> {
    let stats = estimate_query_stats(engine, query)?;
    let mut pushed_filters = Vec::new();
    let mut post_filters = Vec::new();
    for f in &query.filters {
        match f.rhs {
            crate::ir::IrFilterRhs::Const(_) => pushed_filters.push(f.clone()),
            crate::ir::IrFilterRhs::Var(_) => post_filters.push(f.clone()),
        }
    }

    let root_op = if query.patterns.len() == 1 {
        let pat = &query.patterns[0];
        let st = &stats.patterns[0];
        if let Some((role, bucket)) = st.selective_constant {
            let constant = pat
                .constants
                .iter()
                .find(|(r, _)| *r == role)
                .map(|(_, a)| a.clone())
                .expect("constant role present");
            PhysicalOp::IncidenceProbe {
                pattern_idx: 0,
                role,
                constant,
                estimated_rows: bucket,
            }
        } else {
            PhysicalOp::ArchetypeVectorScan {
                pattern_idx: 0,
                estimated_rows: st.estimated_rows,
            }
        }
    } else {
        // Worst-case AGM-bounded cost heuristic: sum of pattern sizes + log factor.
        let total_rows: f64 = stats
            .patterns
            .iter()
            .map(|p| p.estimated_rows.max(1) as f64)
            .sum();
        let estimated_cost = total_rows * (stats.var_order.len().max(1) as f64).log2().max(1.0);
        PhysicalOp::WcojLeapfrog {
            var_order: stats.var_order.clone(),
            pattern_count: query.patterns.len(),
            estimated_cost,
        }
    };

    Ok(PhysicalPlan {
        root_op,
        var_order: stats.var_order,
        pattern_stats: stats.patterns,
        pushed_filters,
        post_filters,
        projection: query.projection.clone(),
        order_by: query.order_by.clone(),
        limit: query.limit,
    })
}
