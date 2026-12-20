//! Semantic validation and Algebraic IR (`LogicalPlan`) lowering for AQL.

use std::collections::BTreeSet;

use axiom_core::{AssertionId, Atom, FrameId, Identity, KindId, RoleId};
use axiom_index::DistanceMetric;

use crate::ast::{
    AggFunc, CompareOp, FilterRhs, FrameExpr, OrderBySpec, PatternTerm, ProjectionItem, QueryStmt,
};
use crate::error::QueryError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogicalPlan {
    HypergraphQuery(IrHypergraphQuery),
    Diff {
        left: FrameId,
        right: FrameId,
    },
    Lineage {
        assertion: AssertionId,
        frame: FrameId,
    },
    Impact {
        assertion: AssertionId,
        frame: FrameId,
    },
    Timeline {
        entity: Identity,
        frame: FrameId,
    },
    Similar {
        query_bits: Vec<u32>,
        top_k: usize,
        frame: FrameId,
        target: Option<(KindId, RoleId)>,
        metric: DistanceMetric,
    },
    Reach {
        kind: KindId,
        parent_role: RoleId,
        child_role: RoleId,
        start: Atom,
        frame: FrameId,
        max_depth: usize,
    },
    Explain(Box<LogicalPlan>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrFrameExpr {
    Named(FrameId),
    Overlay(Vec<FrameId>),
    At { frame: FrameId, valid_at: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrProjection {
    Vars(Vec<String>),
    Aggregates(Vec<(AggFunc, String)>),
    Grouped {
        group_vars: Vec<String>,
        items: Vec<ProjectionItem>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrPattern {
    pub kind: KindId,
    pub kind_label: String,
    pub constants: Vec<(RoleId, Atom)>,
    pub vars: Vec<(RoleId, String)>,
}

impl IrPattern {
    pub fn bound_var_names(&self) -> impl Iterator<Item = &str> {
        self.vars.iter().map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrFilterRhs {
    Const(Atom),
    Var(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrFilter {
    pub var: String,
    pub op: CompareOp,
    pub rhs: IrFilterRhs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrHypergraphQuery {
    pub projection: IrProjection,
    pub frame: IrFrameExpr,
    pub patterns: Vec<IrPattern>,
    pub filters: Vec<IrFilter>,
    pub order_by: Option<OrderBySpec>,
    pub limit: Option<usize>,
    pub all_vars: Vec<String>,
}

/// Resolves a user-facing frame label (`"main"` aliases `"frame:main"`).
pub fn resolve_frame_id(label: &str) -> FrameId {
    if label.eq_ignore_ascii_case("main") {
        FrameId::from_label("frame:main")
    } else {
        FrameId::from_label(label)
    }
}

/// Validates and lowers a parsed [`QueryStmt`] into an Algebraic IR [`LogicalPlan`].
pub fn lower_to_ir(stmt: &QueryStmt) -> Result<LogicalPlan, QueryError> {
    match stmt {
        QueryStmt::Explain(inner) => Ok(LogicalPlan::Explain(Box::new(lower_to_ir(inner)?))),
        QueryStmt::Diff { left, right } => Ok(LogicalPlan::Diff {
            left: resolve_frame_id(left),
            right: resolve_frame_id(right),
        }),
        QueryStmt::Lineage {
            assertion_label,
            frame,
        } => Ok(LogicalPlan::Lineage {
            assertion: AssertionId::from_label(assertion_label),
            frame: resolve_frame_id(frame),
        }),
        QueryStmt::Impact {
            assertion_label,
            frame,
        } => Ok(LogicalPlan::Impact {
            assertion: AssertionId::from_label(assertion_label),
            frame: resolve_frame_id(frame),
        }),
        QueryStmt::Timeline {
            entity_label,
            frame,
        } => Ok(LogicalPlan::Timeline {
            entity: Identity::from_label(entity_label),
            frame: resolve_frame_id(frame),
        }),
        QueryStmt::Similar {
            query_bits,
            top_k,
            frame,
            target,
            metric,
        } => {
            if query_bits.is_empty() {
                return Err(QueryError::Validation(
                    "SIMILAR query vector must not be empty".to_owned(),
                ));
            }
            if *top_k == 0 {
                return Err(QueryError::Validation(
                    "SIMILAR TOP k must be > 0".to_owned(),
                ));
            }
            Ok(LogicalPlan::Similar {
                query_bits: query_bits.clone(),
                top_k: *top_k,
                frame: resolve_frame_id(frame),
                target: target
                    .as_ref()
                    .map(|(k, r)| (KindId::from_label(k), RoleId::from_label(r))),
                metric: *metric,
            })
        }
        QueryStmt::Reach {
            kind,
            parent_role,
            child_role,
            start,
            frame,
            max_depth,
        } => Ok(LogicalPlan::Reach {
            kind: KindId::from_label(kind),
            parent_role: RoleId::from_label(parent_role),
            child_role: RoleId::from_label(child_role),
            start: start.clone(),
            frame: resolve_frame_id(frame),
            max_depth: *max_depth,
        }),
        QueryStmt::Find(q) => {
            if q.patterns.is_empty() {
                return Err(QueryError::Validation(
                    "WHERE clause must contain at least one pattern".to_owned(),
                ));
            }
            if q.projections.is_empty() {
                return Err(QueryError::Validation(
                    "FIND clause must contain at least one projection".to_owned(),
                ));
            }

            let frame = match &q.frame {
                FrameExpr::Named(name) => IrFrameExpr::Named(resolve_frame_id(name)),
                FrameExpr::Overlay(names) => {
                    if names.is_empty() {
                        return Err(QueryError::Validation(
                            "OVERLAY(...) requires at least one frame".to_owned(),
                        ));
                    }
                    IrFrameExpr::Overlay(names.iter().map(|n| resolve_frame_id(n)).collect())
                }
                FrameExpr::At { frame, valid_at } => IrFrameExpr::At {
                    frame: resolve_frame_id(frame),
                    valid_at: *valid_at,
                },
            };

            let mut bound_vars = BTreeSet::new();
            let mut patterns = Vec::with_capacity(q.patterns.len());
            for pat in &q.patterns {
                if pat.bindings.is_empty() {
                    return Err(QueryError::Validation(format!(
                        "pattern for kind '{}' must bind at least one role",
                        pat.kind
                    )));
                }
                let mut constants = Vec::new();
                let mut vars = Vec::new();
                for (role_name, term) in &pat.bindings {
                    let role_id = RoleId::from_label(role_name);
                    match term {
                        PatternTerm::Const(atom) => constants.push((role_id, atom.clone())),
                        PatternTerm::Var(var_name) => {
                            bound_vars.insert(var_name.clone());
                            vars.push((role_id, var_name.clone()));
                        }
                    }
                }
                patterns.push(IrPattern {
                    kind: KindId::from_label(&pat.kind),
                    kind_label: pat.kind.clone(),
                    constants,
                    vars,
                });
            }

            let mut bare_vars = Vec::new();
            let mut aggs = Vec::new();
            for item in &q.projections {
                match item {
                    ProjectionItem::Var(v) => {
                        if !bound_vars.contains(v) {
                            return Err(QueryError::Validation(format!(
                                "projected variable '?{v}' is not bound in WHERE"
                            )));
                        }
                        bare_vars.push(v.clone());
                    }
                    ProjectionItem::Agg { func, var } => {
                        if !bound_vars.contains(var) {
                            return Err(QueryError::Validation(format!(
                                "aggregated variable '?{var}' is not bound in WHERE"
                            )));
                        }
                        aggs.push((*func, var.clone()));
                    }
                }
            }
            for gv in &q.group_by {
                if !bound_vars.contains(gv) {
                    return Err(QueryError::Validation(format!(
                        "GROUP BY variable '?{gv}' is not bound in WHERE"
                    )));
                }
            }
            let projection = if !q.group_by.is_empty() {
                for v in &bare_vars {
                    if !q.group_by.contains(v) {
                        return Err(QueryError::Validation(format!(
                            "projected variable '?{v}' must appear in GROUP BY or be aggregated"
                        )));
                    }
                }
                IrProjection::Grouped {
                    group_vars: q.group_by.clone(),
                    items: q.projections.clone(),
                }
            } else {
                if !bare_vars.is_empty() && !aggs.is_empty() {
                    return Err(QueryError::Validation(
                        "cannot mix bare variables and aggregate functions in the same FIND clause"
                            .to_owned(),
                    ));
                }
                if aggs.is_empty() {
                    IrProjection::Vars(bare_vars)
                } else {
                    IrProjection::Aggregates(aggs)
                }
            };

            let mut filters = Vec::with_capacity(q.filters.len());
            for f in &q.filters {
                if !bound_vars.contains(&f.var) {
                    return Err(QueryError::Validation(format!(
                        "FILTER variable '?{}' is not bound in WHERE",
                        f.var
                    )));
                }
                let rhs = match &f.rhs {
                    FilterRhs::Const(a) => IrFilterRhs::Const(a.clone()),
                    FilterRhs::Var(v) => {
                        if !bound_vars.contains(v) {
                            return Err(QueryError::Validation(format!(
                                "FILTER RHS variable '?{v}' is not bound in WHERE"
                            )));
                        }
                        IrFilterRhs::Var(v.clone())
                    }
                };
                filters.push(IrFilter {
                    var: f.var.clone(),
                    op: f.op,
                    rhs,
                });
            }

            if let Some(order) = &q.order_by {
                if !bound_vars.contains(&order.var) {
                    return Err(QueryError::Validation(format!(
                        "ORDER BY variable '?{}' is not bound in WHERE",
                        order.var
                    )));
                }
                match &projection {
                    IrProjection::Aggregates(_) => {
                        return Err(QueryError::Validation(
                            "ORDER BY is not supported on aggregate queries".to_owned(),
                        ));
                    }
                    IrProjection::Vars(vars) => {
                        if !vars.contains(&order.var) {
                            return Err(QueryError::Validation(format!(
                                "ORDER BY variable '?{}' must appear in FIND projection",
                                order.var
                            )));
                        }
                    }
                    IrProjection::Grouped { items, .. } => {
                        let projected = items
                            .iter()
                            .any(|item| matches!(item, ProjectionItem::Var(v) if v == &order.var));
                        if !projected {
                            return Err(QueryError::Validation(format!(
                                "ORDER BY variable '?{}' must appear in FIND projection",
                                order.var
                            )));
                        }
                    }
                }
            }

            Ok(LogicalPlan::HypergraphQuery(IrHypergraphQuery {
                projection,
                frame,
                patterns,
                filters,
                order_by: q.order_by.clone(),
                limit: q.limit,
                all_vars: bound_vars.into_iter().collect(),
            }))
        }
    }
}
