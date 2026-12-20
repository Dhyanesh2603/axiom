//! Columnar vectorized execution operators (`BATCH_SIZE = 1024`) with late-materialization
//! selection vectors.

use std::collections::BTreeMap;

use axiom_core::{Atom, Literal};

use crate::ast::{AggFunc, OrderBySpec};
use crate::ir::{IrFilter, IrFilterRhs};
use crate::wcoj::eval_compare;

/// Standard vectorized batch size (cache-friendly 1,024-row column slices).
pub const BATCH_SIZE: usize = 1024;

/// Column-oriented batch with a late-materialization selection vector.
#[derive(Debug, Clone)]
pub struct ColumnBatch {
    pub var_names: Vec<String>,
    pub columns: Vec<Vec<Atom>>,
    pub selection: Vec<usize>,
}

impl ColumnBatch {
    /// Splits row-oriented tuples aligned with `var_names` into 1,024-row columnar batches.
    pub fn from_rows(var_names: &[String], rows: &[Vec<Atom>]) -> Vec<Self> {
        if rows.is_empty() {
            return Vec::new();
        }
        let col_count = var_names.len();
        let mut batches = Vec::with_capacity(rows.len().div_ceil(BATCH_SIZE));
        for chunk in rows.chunks(BATCH_SIZE) {
            let mut columns: Vec<Vec<Atom>> = (0..col_count)
                .map(|_| Vec::with_capacity(chunk.len()))
                .collect();
            for row in chunk {
                for (c, val) in row.iter().enumerate() {
                    columns[c].push(val.clone());
                }
            }
            let selection = (0..chunk.len()).collect();
            batches.push(Self {
                var_names: var_names.to_vec(),
                columns,
                selection,
            });
        }
        batches
    }

    /// Narrows `selection` in place (late materialization) for a single filter predicate.
    pub fn apply_filter(&mut self, filter: &IrFilter) {
        let Some(lhs_idx) = self.var_names.iter().position(|v| v == &filter.var) else {
            self.selection.clear();
            return;
        };
        match &filter.rhs {
            IrFilterRhs::Const(rhs) => {
                let col = &self.columns[lhs_idx];
                self.selection
                    .retain(|&row_idx| eval_compare(&col[row_idx], filter.op, rhs));
            }
            IrFilterRhs::Var(rhs_var) => {
                let Some(rhs_idx) = self.var_names.iter().position(|v| v == rhs_var) else {
                    self.selection.clear();
                    return;
                };
                let lhs_col = &self.columns[lhs_idx];
                let rhs_col = &self.columns[rhs_idx];
                self.selection.retain(|&row_idx| {
                    eval_compare(&lhs_col[row_idx], filter.op, &rhs_col[row_idx])
                });
            }
        }
    }

    /// Materializes projected output rows for surviving selection indices only.
    pub fn project_rows(&self, proj_indices: &[usize]) -> Vec<Vec<Atom>> {
        let mut out = Vec::with_capacity(self.selection.len());
        for &row_idx in &self.selection {
            let row = proj_indices
                .iter()
                .map(|&col_idx| self.columns[col_idx][row_idx].clone())
                .collect();
            out.push(row);
        }
        out
    }
}

/// Computes vectorized `COUNT`, `SUM`, `MIN`, and `MAX` over selected indices across all batches.
pub fn evaluate_aggregates(batches: &[ColumnBatch], aggs: &[(AggFunc, usize)]) -> Vec<Atom> {
    let mut results = Vec::with_capacity(aggs.len());
    for &(func, col_idx) in aggs {
        match func {
            AggFunc::Count => {
                let total: u64 = batches.iter().map(|b| b.selection.len() as u64).sum();
                results.push(Atom::uint64(total));
            }
            AggFunc::Sum => {
                let mut sum_i128 = 0i128;
                let mut sum_f64 = 0.0f64;
                let mut saw_u64 = false;
                let mut saw_f64 = false;
                for batch in batches {
                    let col = &batch.columns[col_idx];
                    for &row_idx in &batch.selection {
                        match &col[row_idx] {
                            Atom::Lit(Literal::Int64(v)) => {
                                sum_i128 = sum_i128.saturating_add(i128::from(*v));
                                sum_f64 += *v as f64;
                            }
                            Atom::Lit(Literal::UInt64(v)) => {
                                saw_u64 = true;
                                sum_i128 = sum_i128.saturating_add(i128::from(*v));
                                sum_f64 += *v as f64;
                            }
                            Atom::Lit(Literal::Float64(v)) => {
                                saw_f64 = true;
                                sum_f64 += v.get();
                            }
                            _ => {}
                        }
                    }
                }
                results.push(finalize_sum(sum_i128, sum_f64, saw_u64, saw_f64));
            }
            AggFunc::Avg => {
                let mut sum_f64 = 0.0f64;
                let mut count = 0u64;
                for batch in batches {
                    let col = &batch.columns[col_idx];
                    for &row_idx in &batch.selection {
                        if let Some(v) = atom_as_f64(&col[row_idx]) {
                            sum_f64 += v;
                            count += 1;
                        }
                    }
                }
                if count == 0 {
                    results.push(Atom::Lit(Literal::Null));
                } else {
                    results.push(Atom::float64(sum_f64 / count as f64));
                }
            }
            AggFunc::Min => {
                let mut best: Option<Atom> = None;
                for batch in batches {
                    let col = &batch.columns[col_idx];
                    for &row_idx in &batch.selection {
                        let val = &col[row_idx];
                        if best.as_ref().is_none_or(|b| val < b) {
                            best = Some(val.clone());
                        }
                    }
                }
                results.push(best.unwrap_or(Atom::Lit(Literal::Null)));
            }
            AggFunc::Max => {
                let mut best: Option<Atom> = None;
                for batch in batches {
                    let col = &batch.columns[col_idx];
                    for &row_idx in &batch.selection {
                        let val = &col[row_idx];
                        if best.as_ref().is_none_or(|b| val > b) {
                            best = Some(val.clone());
                        }
                    }
                }
                results.push(best.unwrap_or(Atom::Lit(Literal::Null)));
            }
        }
    }
    results
}

/// Output item inside a grouped aggregation projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupedProjItem {
    /// Emits the group key at this index inside `group_indices`.
    GroupKey(usize),
    /// Computes an aggregate over the specified column index in `ColumnBatch`.
    Agg(AggFunc, usize),
}

fn finalize_sum(sum_i128: i128, sum_f64: f64, saw_u64: bool, saw_f64: bool) -> Atom {
    if saw_f64 {
        Atom::float64(sum_f64)
    } else if saw_u64 {
        if let Ok(u) = u64::try_from(sum_i128) {
            Atom::uint64(u)
        } else if let Ok(i) = i64::try_from(sum_i128) {
            Atom::int64(i)
        } else {
            Atom::float64(sum_i128 as f64)
        }
    } else if let Ok(i) = i64::try_from(sum_i128) {
        Atom::int64(i)
    } else if sum_i128 > i128::from(i64::MAX) {
        Atom::int64(i64::MAX)
    } else {
        Atom::int64(i64::MIN)
    }
}

fn atom_as_f64(atom: &Atom) -> Option<f64> {
    match atom {
        Atom::Lit(Literal::Int64(v)) => Some(*v as f64),
        Atom::Lit(Literal::UInt64(v)) => Some(*v as f64),
        Atom::Lit(Literal::Float64(v)) => Some(v.get()),
        _ => None,
    }
}

/// Evaluates grouped aggregations deterministically (sorted by group key).
pub fn evaluate_grouped_aggregates(
    batches: &[ColumnBatch],
    group_indices: &[usize],
    items: &[GroupedProjItem],
) -> Vec<Vec<Atom>> {
    let mut groups: BTreeMap<Vec<Atom>, Vec<(usize, usize)>> = BTreeMap::new();
    for (b_idx, batch) in batches.iter().enumerate() {
        for &row_idx in &batch.selection {
            let key: Vec<Atom> = group_indices
                .iter()
                .map(|&col_idx| batch.columns[col_idx][row_idx].clone())
                .collect();
            groups.entry(key).or_default().push((b_idx, row_idx));
        }
    }

    let mut out = Vec::with_capacity(groups.len());
    for (key, members) in groups {
        let mut row = Vec::with_capacity(items.len());
        for item in items {
            match *item {
                GroupedProjItem::GroupKey(k_idx) => row.push(key[k_idx].clone()),
                GroupedProjItem::Agg(func, col_idx) => match func {
                    AggFunc::Count => row.push(Atom::uint64(members.len() as u64)),
                    AggFunc::Sum => {
                        let mut sum_i128 = 0i128;
                        let mut sum_f64 = 0.0f64;
                        let mut saw_u64 = false;
                        let mut saw_f64 = false;
                        for &(b_idx, row_idx) in &members {
                            match &batches[b_idx].columns[col_idx][row_idx] {
                                Atom::Lit(Literal::Int64(v)) => {
                                    sum_i128 = sum_i128.saturating_add(i128::from(*v));
                                    sum_f64 += *v as f64;
                                }
                                Atom::Lit(Literal::UInt64(v)) => {
                                    saw_u64 = true;
                                    sum_i128 = sum_i128.saturating_add(i128::from(*v));
                                    sum_f64 += *v as f64;
                                }
                                Atom::Lit(Literal::Float64(v)) => {
                                    saw_f64 = true;
                                    sum_f64 += v.get();
                                }
                                _ => {}
                            }
                        }
                        row.push(finalize_sum(sum_i128, sum_f64, saw_u64, saw_f64));
                    }
                    AggFunc::Avg => {
                        let mut sum_f64 = 0.0f64;
                        let mut count = 0u64;
                        for &(b_idx, row_idx) in &members {
                            if let Some(v) = atom_as_f64(&batches[b_idx].columns[col_idx][row_idx])
                            {
                                sum_f64 += v;
                                count += 1;
                            }
                        }
                        if count == 0 {
                            row.push(Atom::Lit(Literal::Null));
                        } else {
                            row.push(Atom::float64(sum_f64 / count as f64));
                        }
                    }
                    AggFunc::Min => {
                        let mut best: Option<Atom> = None;
                        for &(b_idx, row_idx) in &members {
                            let val = &batches[b_idx].columns[col_idx][row_idx];
                            if best.as_ref().is_none_or(|b| val < b) {
                                best = Some(val.clone());
                            }
                        }
                        row.push(best.unwrap_or(Atom::Lit(Literal::Null)));
                    }
                    AggFunc::Max => {
                        let mut best: Option<Atom> = None;
                        for &(b_idx, row_idx) in &members {
                            let val = &batches[b_idx].columns[col_idx][row_idx];
                            if best.as_ref().is_none_or(|b| val > b) {
                                best = Some(val.clone());
                            }
                        }
                        row.push(best.unwrap_or(Atom::Lit(Literal::Null)));
                    }
                },
            }
        }
        out.push(row);
    }
    out
}

/// Applies optional `ORDER BY` and `LIMIT` to projected rows.
pub fn sort_and_limit(
    rows: &mut Vec<Vec<Atom>>,
    proj_vars: &[String],
    order_by: Option<&OrderBySpec>,
    limit: Option<usize>,
) {
    if let Some(ord) = order_by
        && let Some(idx) = proj_vars.iter().position(|v| v == &ord.var)
    {
        rows.sort_by(|a, b| {
            let cmp = a[idx].cmp(&b[idx]);
            if ord.descending { cmp.reverse() } else { cmp }
        });
    }
    if let Some(lim) = limit {
        rows.truncate(lim);
    }
}
