//! Continuous differential incremental views maintained as Z-sets (`row -> +multiplicity`)
//! and refreshed in **O(Δ)** via `CausalBitmap::difference_iter` + exact telescoping
//! semi-naive WCOJ evaluation.

use std::collections::BTreeMap;

use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, FrameId};
use axiom_engine::AxiomEngine;
use axiom_index::CausalBitmap;
use axiom_storage::Vfs;

use crate::error::QueryError;
use crate::ir::{IrFrameExpr, IrHypergraphQuery, IrProjection, LogicalPlan, lower_to_ir};
use crate::parser::parse_aql;
use crate::planner::plan_query;
use crate::vectorized::ColumnBatch;
use crate::wcoj::{
    assertion_matches_constants, fetch_matching_assertions, wcoj_with_fixed_pattern,
};

/// Net changes emitted by a single [`IncrementalView::refresh`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewDelta {
    pub inserted_rows: Vec<Vec<Atom>>,
    pub deleted_rows: Vec<Vec<Atom>>,
    pub delta_assertions_processed: usize,
}

/// Continuous Z-set materialized view anchored to a single `FrameId`.
#[derive(Debug, Clone)]
pub struct IncrementalView {
    frame_id: FrameId,
    query: IrHypergraphQuery,
    var_order: Vec<String>,
    proj_indices: Vec<usize>,
    columns: Vec<String>,
    last_closure: CausalBitmap,
    last_superseded: CausalBitmap,
    active_by_pattern: Vec<BTreeMap<AssertionId, Assertion>>,
    rows: BTreeMap<Vec<Atom>, i64>,
}

impl IncrementalView {
    /// Parses, optimizes, and materializes an initial [`IncrementalView`] over `engine`.
    pub fn create<V: Vfs>(engine: &AxiomEngine<V>, aql: &str) -> Result<Self, QueryError> {
        let ast = parse_aql(aql)?;
        let ir = lower_to_ir(&ast)?;
        let LogicalPlan::HypergraphQuery(query) = ir else {
            return Err(QueryError::Validation(
                "IncrementalView requires a FIND hypergraph query".to_owned(),
            ));
        };
        let frame_id = match query.frame {
            IrFrameExpr::Named(fid) => fid,
            _ => {
                return Err(QueryError::Validation(
                    "IncrementalView currently targets a single named Frame".to_owned(),
                ));
            }
        };
        let IrProjection::Vars(ref proj_vars) = query.projection else {
            return Err(QueryError::Validation(
                "IncrementalView currently supports variable projections (not aggregates)"
                    .to_owned(),
            ));
        };

        let plan = plan_query(engine, &query)?;
        let var_order = plan.var_order;
        let proj_indices: Vec<usize> = proj_vars
            .iter()
            .map(|name| {
                var_order
                    .iter()
                    .position(|v| v == name)
                    .expect("validated projection var present")
            })
            .collect();

        let (closure_ref, superseded_ref) = engine.frame_bitmaps(frame_id)?;
        let last_closure = closure_ref.clone();
        let last_superseded = superseded_ref.clone();

        let mut active_by_pattern = Vec::with_capacity(query.patterns.len());
        for pat in &query.patterns {
            let mut map = BTreeMap::new();
            for a in fetch_matching_assertions(engine, &query.frame, pat)? {
                map.insert(a.aid, a.clone());
            }
            active_by_pattern.push(map);
        }

        let joined = crate::wcoj::execute_wcoj(engine, &query, &var_order, &plan.pushed_filters)?;
        let mut batches = ColumnBatch::from_rows(&var_order, &joined);
        for batch in &mut batches {
            for f in &plan.post_filters {
                batch.apply_filter(f);
            }
        }
        let mut rows: BTreeMap<Vec<Atom>, i64> = BTreeMap::new();
        for batch in &batches {
            for r in batch.project_rows(&proj_indices) {
                *rows.entry(r).or_insert(0) += 1;
            }
        }

        Ok(Self {
            frame_id,
            columns: proj_vars.clone(),
            query,
            var_order,
            proj_indices,
            last_closure,
            last_superseded,
            active_by_pattern,
            rows,
        })
    }

    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Returns all currently materialized distinct rows with positive Z-set multiplicity.
    pub fn rows(&self) -> Vec<Vec<Atom>> {
        self.rows.keys().cloned().collect()
    }

    /// Returns the Z-set multiplicity map (`row -> count > 0`).
    pub fn zset(&self) -> &BTreeMap<Vec<Atom>, i64> {
        &self.rows
    }

    /// Refreshes this view strictly from causal bitmap deltas (`cur \ last`) using exact
    /// telescoping semi-naive WCOJ evaluation — zero full-frame re-scan!
    pub fn refresh<V: Vfs>(&mut self, engine: &AxiomEngine<V>) -> Result<ViewDelta, QueryError> {
        let (cur_closure, cur_superseded) = engine.frame_bitmaps(self.frame_id)?;
        let valid_at = engine.get_frame(self.frame_id).and_then(|f| f.valid_at);

        let mut ins_assertions = Vec::new();
        for seq in cur_closure.difference_iter(&self.last_closure) {
            if cur_superseded.contains(seq) {
                continue;
            }
            let Some(aid) = engine.index().causal.aid_of(seq) else {
                continue;
            };
            let Some(a) = engine.get_assertion(aid) else {
                continue;
            };
            if a.op != AssertionOp::Assert {
                continue;
            }
            if let Some(t) = valid_at
                && !a.t_valid.contains(t)
            {
                continue;
            }
            ins_assertions.push(a.clone());
        }

        let mut del_assertions = Vec::new();
        for seq in cur_superseded.difference_iter(&self.last_superseded) {
            if !self.last_closure.contains(seq) || self.last_superseded.contains(seq) {
                continue;
            }
            let Some(aid) = engine.index().causal.aid_of(seq) else {
                continue;
            };
            let Some(a) = engine.get_assertion(aid) else {
                continue;
            };
            if a.op != AssertionOp::Assert {
                continue;
            }
            if let Some(t) = valid_at
                && !a.t_valid.contains(t)
            {
                continue;
            }
            del_assertions.push(a.clone());
        }

        let delta_assertions_processed = ins_assertions.len() + del_assertions.len();
        if delta_assertions_processed == 0 {
            self.last_closure = cur_closure.clone();
            self.last_superseded = cur_superseded.clone();
            return Ok(ViewDelta {
                inserted_rows: Vec::new(),
                deleted_rows: Vec::new(),
                delta_assertions_processed: 0,
            });
        }

        let mut pushed_filters = Vec::new();
        let mut post_filters = Vec::new();
        for f in &self.query.filters {
            match f.rhs {
                crate::ir::IrFilterRhs::Const(_) => pushed_filters.push(f.clone()),
                crate::ir::IrFilterRhs::Var(_) => post_filters.push(f.clone()),
            }
        }

        let p_count = self.query.patterns.len();
        let mut ins_by_pat: Vec<Vec<Assertion>> = vec![Vec::new(); p_count];
        let mut del_by_pat: Vec<Vec<Assertion>> = vec![Vec::new(); p_count];
        for (p_idx, pat) in self.query.patterns.iter().enumerate() {
            for a in &ins_assertions {
                if assertion_matches_constants(a, pat) {
                    ins_by_pat[p_idx].push(a.clone());
                }
            }
            for a in &del_assertions {
                if assertion_matches_constants(a, pat)
                    && self.active_by_pattern[p_idx].contains_key(&a.aid)
                {
                    del_by_pat[p_idx].push(a.clone());
                }
            }
        }

        // Exact telescoping sum:
        //   new_0 × ... × new_{k-1} - old_0 × ... × old_{k-1}
        // = Σ_p (new_0 × ... × new_{p-1} × (ins_p - del_p) × old_{p+1} × ... × old_{k-1})
        let mut working: Vec<Vec<Assertion>> = self
            .active_by_pattern
            .iter()
            .map(|m| m.values().cloned().collect())
            .collect();
        let mut net_delta: BTreeMap<Vec<Atom>, i64> = BTreeMap::new();

        for p_idx in 0..p_count {
            for a in &ins_by_pat[p_idx] {
                let raw = wcoj_with_fixed_pattern(
                    &self.query.patterns,
                    &self.var_order,
                    &pushed_filters,
                    p_idx,
                    a,
                    &working,
                );
                apply_delta_rows(
                    &self.var_order,
                    &self.proj_indices,
                    &post_filters,
                    &raw,
                    1,
                    &mut net_delta,
                );
            }
            for a in &del_by_pat[p_idx] {
                let raw = wcoj_with_fixed_pattern(
                    &self.query.patterns,
                    &self.var_order,
                    &pushed_filters,
                    p_idx,
                    a,
                    &working,
                );
                apply_delta_rows(
                    &self.var_order,
                    &self.proj_indices,
                    &post_filters,
                    &raw,
                    -1,
                    &mut net_delta,
                );
            }

            // Advance pattern p_idx from `old_p` to `new_p` for subsequent telescoping terms.
            for a in &del_by_pat[p_idx] {
                self.active_by_pattern[p_idx].remove(&a.aid);
            }
            for a in &ins_by_pat[p_idx] {
                self.active_by_pattern[p_idx].insert(a.aid, a.clone());
            }
            working[p_idx] = self.active_by_pattern[p_idx].values().cloned().collect();
        }

        let mut inserted_rows = Vec::new();
        let mut deleted_rows = Vec::new();
        for (row, delta) in net_delta {
            if delta == 0 {
                continue;
            }
            let prev = self.rows.get(&row).copied().unwrap_or(0);
            let next = prev + delta;
            if next <= 0 {
                self.rows.remove(&row);
                if prev > 0 {
                    deleted_rows.push(row);
                }
            } else {
                self.rows.insert(row.clone(), next);
                if prev <= 0 {
                    inserted_rows.push(row);
                }
            }
        }

        self.last_closure = cur_closure.clone();
        self.last_superseded = cur_superseded.clone();

        Ok(ViewDelta {
            inserted_rows,
            deleted_rows,
            delta_assertions_processed,
        })
    }
}

fn apply_delta_rows(
    var_order: &[String],
    proj_indices: &[usize],
    post_filters: &[crate::ir::IrFilter],
    raw: &[Vec<Atom>],
    sign: i64,
    net_delta: &mut BTreeMap<Vec<Atom>, i64>,
) {
    if raw.is_empty() {
        return;
    }
    let mut batches = ColumnBatch::from_rows(var_order, raw);
    for batch in &mut batches {
        for f in post_filters {
            batch.apply_filter(f);
        }
        for row in batch.project_rows(proj_indices) {
            *net_delta.entry(row).or_insert(0) += sign;
        }
    }
}
