//! Native **Axiom Query Language (AQL)** engine:
//! - Zero-dependency lexer, recursive-descent parser, AST, and Algebraic IR
//! - Cost-based hypergraph optimizer & Worst-Case Optimal Join (WCOJ) leapfrog engine
//! - Columnar vectorized execution & Z-set continuous differential incremental views

#![forbid(unsafe_code)]

pub mod ast;
pub mod error;
pub mod ir;
pub mod lexer;
pub mod parser;
pub mod planner;
pub mod stats;
pub mod wcoj;

pub use ast::{
    AggFunc, CompareOp, FilterExpr, FilterRhs, FindQuery, FrameExpr, OrderBySpec, PatternAtom,
    PatternTerm, ProjectionItem, QueryStmt,
};
pub use error::QueryError;
pub use ir::{
    IrFilter, IrFilterRhs, IrFrameExpr, IrHypergraphQuery, IrPattern, IrProjection, LogicalPlan,
    lower_to_ir, resolve_frame_id,
};
pub use parser::parse_aql;
pub use planner::{PhysicalOp, PhysicalPlan, plan_query};
pub use stats::{PatternStats, QueryStats, estimate_query_stats};
pub use wcoj::{eval_compare, execute_wcoj, leapfrog_intersect, wcoj_with_fixed_pattern};
