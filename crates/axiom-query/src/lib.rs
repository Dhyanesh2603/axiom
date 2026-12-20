//! Native **Axiom Query Language (AQL)** engine:
//! - Zero-dependency lexer, recursive-descent parser, AST, and Algebraic IR
//! - Cost-based hypergraph optimizer & Worst-Case Optimal Join (WCOJ) leapfrog engine
//! - Columnar vectorized execution & Z-set continuous differential incremental views

#![forbid(unsafe_code)]

pub mod ast;
pub mod differential;
pub mod error;
pub mod executor;
pub mod ir;
pub mod lexer;
pub mod parser;
pub mod planner;
pub mod stats;
pub mod vectorized;
pub mod wcoj;

pub use ast::{
    AggFunc, CompareOp, FilterExpr, FilterRhs, FindQuery, FrameExpr, OrderBySpec, PatternAtom,
    PatternTerm, ProjectionItem, QueryStmt,
};
pub use differential::{
    AggDelta, IncrementalAggView, IncrementalView, VIEW_CHECKPOINT_MAGIC, VIEW_CHECKPOINT_VERSION,
    ViewDelta,
};
pub use error::QueryError;
pub use executor::{DiffRow, QueryEngine, QueryResult, describe_frame_diff};
pub use ir::{
    IrFilter, IrFilterRhs, IrFrameExpr, IrHypergraphQuery, IrPattern, IrProjection, LogicalPlan,
    lower_to_ir, resolve_frame_id,
};
pub use parser::parse_aql;
pub use planner::{PhysicalOp, PhysicalPlan, plan_query};
pub use stats::{PatternStats, QueryStats, estimate_query_stats};
pub use vectorized::{
    BATCH_SIZE, ColumnBatch, GroupedProjItem, evaluate_aggregates, evaluate_grouped_aggregates,
    sort_and_limit,
};
pub use wcoj::{
    PatternTrie, PatternTuples, eval_compare, execute_wcoj, leapfrog_intersect,
    wcoj_with_cached_tries, wcoj_with_cached_tuples, wcoj_with_fixed_pattern,
};
