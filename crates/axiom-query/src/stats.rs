//! Live cardinality and variable-selectivity estimation over `MultiAxisIndex`.

use std::collections::BTreeMap;

use axiom_core::RoleId;
use axiom_engine::AxiomEngine;
use axiom_storage::Vfs;

use crate::error::QueryError;
use crate::ir::{IrFrameExpr, IrHypergraphQuery, IrPattern};

/// Per-pattern cardinality estimate produced from live index statistics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternStats {
    pub pattern_idx: usize,
    pub kind_label: String,
    pub estimated_rows: usize,
    pub selective_constant: Option<(RoleId, usize)>,
}

/// Complete live statistics snapshot used by the cost-based hypergraph planner.
#[derive(Debug, Clone)]
pub struct QueryStats {
    pub frame_active_estimate: usize,
    pub patterns: Vec<PatternStats>,
    pub var_order: Vec<String>,
}

/// Estimates cardinalities directly from `AxiomEngine`'s live `MultiAxisIndex` and `CausalBitmap`s.
pub fn estimate_query_stats<V: Vfs>(
    engine: &AxiomEngine<V>,
    query: &IrHypergraphQuery,
) -> Result<QueryStats, QueryError> {
    let frame_active_estimate = match &query.frame {
        IrFrameExpr::Named(fid) | IrFrameExpr::At { frame: fid, .. } => {
            let (closure, superseded) = engine.frame_bitmaps(*fid)?;
            closure.difference_iter(superseded).count()
        }
        IrFrameExpr::Overlay(fids) => {
            let mut sum = 0usize;
            for fid in fids {
                let (closure, superseded) = engine.frame_bitmaps(*fid)?;
                sum = sum.saturating_add(closure.difference_iter(superseded).count());
            }
            sum
        }
    };

    let mut patterns = Vec::with_capacity(query.patterns.len());
    for (idx, pat) in query.patterns.iter().enumerate() {
        patterns.push(estimate_pattern(
            engine,
            idx,
            pat,
            &query.frame,
            frame_active_estimate,
        ));
    }

    let var_order = choose_var_order(&query.patterns, &patterns, &query.all_vars);
    Ok(QueryStats {
        frame_active_estimate,
        patterns,
        var_order,
    })
}

fn estimate_pattern<V: Vfs>(
    engine: &AxiomEngine<V>,
    pattern_idx: usize,
    pat: &IrPattern,
    frame: &IrFrameExpr,
    frame_active_estimate: usize,
) -> PatternStats {
    let mut best_const: Option<(RoleId, usize)> = None;
    for (role, atom) in &pat.constants {
        let bucket = engine
            .index()
            .incidence
            .lookup_kind_role_atom(pat.kind, *role, atom)
            .map_or(0, |s| s.len());
        if best_const.is_none_or(|(_, cur)| bucket < cur) {
            best_const = Some((*role, bucket));
        }
    }
    let estimated_rows = match best_const {
        Some((_, bucket)) => bucket,
        None => match frame {
            IrFrameExpr::Named(fid) | IrFrameExpr::At { frame: fid, .. } => {
                if let Ok((closure, superseded)) = engine.frame_bitmaps(*fid) {
                    closure
                        .difference_iter(superseded)
                        .filter(|&seq| {
                            engine
                                .index()
                                .causal
                                .aid_of(seq)
                                .and_then(|aid| engine.get_assertion(aid))
                                .is_some_and(|a| {
                                    a.op == axiom_core::AssertionOp::Assert && a.kind == pat.kind
                                })
                        })
                        .count()
                } else {
                    frame_active_estimate.max(1)
                }
            }
            IrFrameExpr::Overlay(_) => frame_active_estimate.max(1),
        },
    };
    PatternStats {
        pattern_idx,
        kind_label: pat.kind_label.clone(),
        estimated_rows,
        selective_constant: best_const,
    }
}

/// Chooses lowest-cardinality-first variable elimination ordering (breaking ties by
/// highest hypergraph degree, then lexicographically for determinism).
fn choose_var_order(
    patterns: &[IrPattern],
    stats: &[PatternStats],
    all_vars: &[String],
) -> Vec<String> {
    let mut min_card: BTreeMap<&str, usize> = BTreeMap::new();
    let mut degree: BTreeMap<&str, usize> = BTreeMap::new();

    for (pat, st) in patterns.iter().zip(stats.iter()) {
        for var in pat.bound_var_names() {
            min_card
                .entry(var)
                .and_modify(|c| *c = (*c).min(st.estimated_rows))
                .or_insert(st.estimated_rows);
            *degree.entry(var).or_insert(0) += 1;
        }
    }

    let mut ordered: Vec<String> = all_vars.to_vec();
    ordered.sort_by(|a, b| {
        let ca = min_card.get(a.as_str()).copied().unwrap_or(usize::MAX);
        let cb = min_card.get(b.as_str()).copied().unwrap_or(usize::MAX);
        let da = degree.get(a.as_str()).copied().unwrap_or(0);
        let db = degree.get(b.as_str()).copied().unwrap_or(0);
        ca.cmp(&cb).then_with(|| db.cmp(&da)).then_with(|| a.cmp(b))
    });
    ordered
}
