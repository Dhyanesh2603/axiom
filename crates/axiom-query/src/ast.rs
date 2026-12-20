//! Typed Abstract Syntax Tree (AST) for AQL (Axiom Query Language).

use axiom_core::Atom;
use axiom_index::DistanceMetric;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryStmt {
    Find(FindQuery),
    Diff {
        left: String,
        right: String,
    },
    Lineage {
        assertion_label: String,
        frame: String,
    },
    Impact {
        assertion_label: String,
        frame: String,
    },
    Timeline {
        entity_label: String,
        frame: String,
    },
    Similar {
        /// Canonical `f32::to_bits()` vector elements to preserve `Eq`.
        query_bits: Vec<u32>,
        top_k: usize,
        frame: String,
        target: Option<(String, String)>,
        metric: DistanceMetric,
    },
    Reach {
        kind: String,
        parent_role: String,
        child_role: String,
        start: Atom,
        frame: String,
        max_depth: usize,
    },
    Explain(Box<QueryStmt>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindQuery {
    pub projections: Vec<ProjectionItem>,
    pub frame: FrameExpr,
    pub patterns: Vec<PatternAtom>,
    pub filters: Vec<FilterExpr>,
    pub group_by: Vec<String>,
    pub order_by: Option<OrderBySpec>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameExpr {
    Named(String),
    Overlay(Vec<String>),
    At { frame: String, valid_at: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionItem {
    Var(String),
    Agg { func: AggFunc, var: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternAtom {
    pub kind: String,
    pub bindings: Vec<(String, PatternTerm)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternTerm {
    Var(String),
    Const(Atom),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    Neq,
    Lt,
    LtEq,
    Gt,
    GtEq,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterRhs {
    Const(Atom),
    Var(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterExpr {
    pub var: String,
    pub op: CompareOp,
    pub rhs: FilterRhs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderBySpec {
    pub var: String,
    pub descending: bool,
}
