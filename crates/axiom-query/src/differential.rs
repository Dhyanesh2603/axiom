//! Continuous differential incremental views maintained as Z-sets (`row -> +multiplicity`)
//! and refreshed in **O(Δ)** via `CausalBitmap::difference_iter`, incrementally cached
//! [`PatternTuples`], and exact telescoping semi-naive WCOJ evaluation.

use std::collections::BTreeMap;

use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, FrameId};
use axiom_engine::AxiomEngine;
use axiom_index::CausalBitmap;
use axiom_storage::Vfs;

use crate::error::QueryError;
use crate::ir::{
    IrFilter, IrFilterRhs, IrFrameExpr, IrHypergraphQuery, IrProjection, LogicalPlan, lower_to_ir,
};
use crate::parser::parse_aql;
use crate::planner::plan_query;
use crate::vectorized::ColumnBatch;
use crate::wcoj::{
    PatternTrie, PatternTuples, assertion_matches_constants, fetch_matching_assertions,
    wcoj_with_cached_tries,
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
    pushed_filters: Vec<IrFilter>,
    post_filters: Vec<IrFilter>,
    proj_indices: Vec<usize>,
    columns: Vec<String>,
    last_closure: CausalBitmap,
    last_superseded: CausalBitmap,
    active_by_pattern: Vec<BTreeMap<AssertionId, Assertion>>,
    cached_tries: Vec<PatternTrie>,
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
        let pushed_filters = plan.pushed_filters;
        let post_filters = plan.post_filters;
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
        let mut cached_tries = Vec::with_capacity(query.patterns.len());
        for pat in &query.patterns {
            let mut map = BTreeMap::new();
            let fetched = fetch_matching_assertions(engine, &query.frame, pat)?;
            for a in &fetched {
                map.insert(a.aid, (*a).clone());
            }
            cached_tries.push(PatternTrie::from_assertions(
                fetched.into_iter(),
                pat,
                &var_order,
                &pushed_filters,
            ));
            active_by_pattern.push(map);
        }

        let joined = crate::wcoj::execute_wcoj(engine, &query, &var_order, &pushed_filters)?;
        let mut batches = ColumnBatch::from_rows(&var_order, &joined);
        for batch in &mut batches {
            for f in &post_filters {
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
            pushed_filters,
            post_filters,
            proj_indices,
            last_closure,
            last_superseded,
            active_by_pattern,
            cached_tries,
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

    /// Refreshes this view strictly from causal bitmap deltas (`cur \ last`) using
    /// incrementally maintained [`PatternTuples`] and exact telescoping semi-naive WCOJ.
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

        let p_count = self.query.patterns.len();
        let mut net_delta: BTreeMap<Vec<Atom>, i64> = BTreeMap::new();

        // Exact telescoping sum updated incrementally against `self.cached_tries`:
        //   new_0 × ... × new_{k-1} - old_0 × ... × old_{k-1}
        // = Σ_p (new_0 × ... × new_{p-1} × (ins_p - del_p) × old_{p+1} × ... × old_{k-1})
        for p_idx in 0..p_count {
            let pat = &self.query.patterns[p_idx];
            let mut ins_tuples = Vec::new();
            let mut ins_raw = Vec::new();
            for a in &ins_assertions {
                if assertion_matches_constants(a, pat) {
                    let single =
                        PatternTuples::from_single(a, pat, &self.var_order, &self.pushed_filters);
                    if !single.counts.is_empty() {
                        let single_trie = PatternTrie::from_tuples(&single);
                        let raw = wcoj_with_cached_tries(
                            &self.cached_tries,
                            p_idx,
                            &single_trie,
                            self.var_order.len(),
                        );
                        apply_delta_rows(
                            &self.var_order,
                            &self.proj_indices,
                            &self.post_filters,
                            &raw,
                            1,
                            &mut net_delta,
                        );
                        ins_tuples.push(single);
                    }
                    ins_raw.push(a.clone());
                }
            }

            let mut del_tuples = Vec::new();
            let mut del_raw = Vec::new();
            for a in &del_assertions {
                if assertion_matches_constants(a, pat)
                    && self.active_by_pattern[p_idx].contains_key(&a.aid)
                {
                    let single =
                        PatternTuples::from_single(a, pat, &self.var_order, &self.pushed_filters);
                    if !single.counts.is_empty() {
                        let single_trie = PatternTrie::from_tuples(&single);
                        let raw = wcoj_with_cached_tries(
                            &self.cached_tries,
                            p_idx,
                            &single_trie,
                            self.var_order.len(),
                        );
                        apply_delta_rows(
                            &self.var_order,
                            &self.proj_indices,
                            &self.post_filters,
                            &raw,
                            -1,
                            &mut net_delta,
                        );
                        del_tuples.push(single);
                    }
                    del_raw.push(a.clone());
                }
            }

            // Advance pattern p_idx from `old_p` to `new_p` incrementally in O(|delta| * depth * log deg)!
            for dt in &del_tuples {
                for (tuple, &mult) in &dt.counts {
                    for _ in 0..mult {
                        self.cached_tries[p_idx].remove_tuple(tuple);
                    }
                }
            }
            for it in &ins_tuples {
                for (tuple, &mult) in &it.counts {
                    for _ in 0..mult {
                        self.cached_tries[p_idx].insert_tuple(tuple);
                    }
                }
            }
            for a in del_raw {
                self.active_by_pattern[p_idx].remove(&a.aid);
            }
            for a in ins_raw {
                self.active_by_pattern[p_idx].insert(a.aid, a);
            }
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
    post_filters: &[IrFilter],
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
            if matches!(f.rhs, IrFilterRhs::Var(_)) {
                batch.apply_filter(f);
            }
        }
        for row in batch.project_rows(proj_indices) {
            *net_delta.entry(row).or_insert(0) += sign;
        }
    }
}
