//! Continuous differential incremental views maintained as Z-sets (`row -> +multiplicity`)
//! and refreshed in **O(Δ)** via `CausalBitmap::difference_iter`, incrementally cached
//! [`PatternTuples`], and exact telescoping semi-naive WCOJ evaluation.

use std::collections::BTreeMap;

use axiom_codec::{
    ByteReader, ByteWriter, SymbolTable, crc32c, decode_assertion_block, decode_atom,
    decode_symbol_table_block, encode_assertion_block, encode_atom, encode_symbol_table_block,
};
use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, CanonicalF64, FrameId, Literal};
use axiom_engine::AxiomEngine;
use axiom_index::{CausalBitmap, SeqId};
use axiom_storage::Vfs;

pub const VIEW_CHECKPOINT_MAGIC: [u8; 4] = *b"AXVW";
pub const VIEW_CHECKPOINT_VERSION: u16 = 1;

use crate::ast::{AggFunc, ProjectionItem};
use crate::error::QueryError;
use crate::ir::{
    IrFilter, IrFilterRhs, IrFrameExpr, IrHypergraphQuery, IrProjection, LogicalPlan, lower_to_ir,
};
use crate::parser::parse_aql;
use crate::planner::plan_query;
use crate::vectorized::{ColumnBatch, GroupedProjItem};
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
    aql: String,
    frame_id: FrameId,
    query: IrHypergraphQuery,
    var_order: Vec<String>,
    pushed_filters: Vec<IrFilter>,
    post_filters: Vec<IrFilter>,
    proj_indices: Vec<usize>,
    columns: Vec<String>,
    last_closure: CausalBitmap,
    last_superseded: CausalBitmap,
    index_epoch: Option<(u64, u64)>,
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
        if query.order_by.is_some() || query.limit.is_some() {
            return Err(QueryError::Validation(
                "IncrementalView does not support ORDER BY or LIMIT".to_owned(),
            ));
        }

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
            aql: aql.to_owned(),
            frame_id,
            columns: proj_vars.clone(),
            query,
            var_order,
            pushed_filters,
            post_filters,
            proj_indices,
            last_closure,
            last_superseded,
            index_epoch: Some(engine.index().epoch()),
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
        let cur_epoch = Some(engine.index().epoch());
        let (ins_assertions, del_assertions) = collect_frame_deltas(
            engine,
            self.frame_id,
            &self.query.patterns,
            &self.active_by_pattern,
            &self.last_closure,
            &self.last_superseded,
            self.index_epoch,
            cur_closure,
            cur_superseded,
            cur_epoch,
        );

        let delta_assertions_processed = ins_assertions.len() + del_assertions.len();
        if delta_assertions_processed == 0 {
            self.last_closure = cur_closure.clone();
            self.last_superseded = cur_superseded.clone();
            self.index_epoch = cur_epoch;
            return Ok(ViewDelta {
                inserted_rows: Vec::new(),
                deleted_rows: Vec::new(),
                delta_assertions_processed: 0,
            });
        }

        let net_delta = step_pattern_tries(
            &self.query.patterns,
            &self.var_order,
            &self.pushed_filters,
            &self.post_filters,
            &self.proj_indices,
            &ins_assertions,
            &del_assertions,
            &mut self.active_by_pattern,
            &mut self.cached_tries,
        );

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
        self.index_epoch = cur_epoch;

        Ok(ViewDelta {
            inserted_rows,
            deleted_rows,
            delta_assertions_processed,
        })
    }

    /// Encodes this materialized view into a CRC32C-verified binary `.axview` (`AXVW` v1)
    /// checkpoint containing the query, `var_order`, bitmaps, active assertions, and Z-set rows.
    pub fn encode_checkpoint(&self) -> Result<Vec<u8>, QueryError> {
        let mut body = ByteWriter::new();
        body.write_bytes(&VIEW_CHECKPOINT_MAGIC);
        body.write_u16_le(VIEW_CHECKPOINT_VERSION);
        body.write_identity(self.frame_id.as_identity());

        let aql_bytes = self.aql.as_bytes();
        let aql_len = u32::try_from(aql_bytes.len())
            .map_err(|_| QueryError::Validation("AQL exceeds u32 length".to_owned()))?;
        body.write_u32_le(aql_len);
        body.write_bytes(aql_bytes);

        let vo_len = u32::try_from(self.var_order.len())
            .map_err(|_| QueryError::Validation("var_order exceeds u32 length".to_owned()))?;
        body.write_u32_le(vo_len);
        for v in &self.var_order {
            let vb = v.as_bytes();
            body.write_u32_le(vb.len() as u32);
            body.write_bytes(vb);
        }

        let closure_ids: Vec<u32> = self.last_closure.iter().map(|s| s.0).collect();
        body.write_u32_le(closure_ids.len() as u32);
        for id in closure_ids {
            body.write_u32_le(id);
        }

        let sup_ids: Vec<u32> = self.last_superseded.iter().map(|s| s.0).collect();
        body.write_u32_le(sup_ids.len() as u32);
        for id in sup_ids {
            body.write_u32_le(id);
        }

        body.write_u32_le(self.active_by_pattern.len() as u32);
        for map in &self.active_by_pattern {
            let assertions: Vec<Assertion> = map.values().cloned().collect();
            let mut syms = SymbolTable::new();
            let ab = encode_assertion_block(&assertions, &mut syms)?;
            let sb = encode_symbol_table_block(&syms)?;
            body.write_u32_le(sb.len() as u32);
            body.write_bytes(&sb);
            body.write_u32_le(ab.len() as u32);
            body.write_bytes(&ab);
        }

        body.write_u32_le(self.rows.len() as u32);
        for (row, &mult) in &self.rows {
            body.write_u32_le(row.len() as u32);
            for atom in row {
                encode_atom(atom, &mut body)?;
            }
            body.write_i64_le(mult);
        }

        let payload = body.into_bytes();
        let crc = crc32c(&payload);
        let mut out = ByteWriter::with_capacity(payload.len() + 4);
        out.write_bytes(&payload);
        out.write_u32_le(crc);
        Ok(out.into_bytes())
    }

    /// Decodes and CRC32C-verifies an `.axview` (`AXVW` v1) checkpoint, reconstructing
    /// every `PatternTrie` directly from persisted assertions without scanning the fabric.
    pub fn decode_checkpoint(bytes: &[u8]) -> Result<Self, QueryError> {
        if bytes.len() < 4 + 2 + 16 + 4 {
            return Err(QueryError::Validation(
                "AXVW checkpoint too short".to_owned(),
            ));
        }
        let body_len = bytes.len() - 4;
        let payload = &bytes[..body_len];
        let expected_crc = u32::from_le_bytes([
            bytes[body_len],
            bytes[body_len + 1],
            bytes[body_len + 2],
            bytes[body_len + 3],
        ]);
        let actual_crc = crc32c(payload);
        if actual_crc != expected_crc {
            return Err(QueryError::Validation(format!(
                "AXVW checkpoint CRC32C mismatch: expected 0x{expected_crc:08x}, found 0x{actual_crc:08x}"
            )));
        }

        let mut r = ByteReader::new(payload);
        let magic = r.read_exact::<4>()?;
        if magic != VIEW_CHECKPOINT_MAGIC {
            return Err(QueryError::Validation(format!(
                "invalid AXVW magic: {magic:?}"
            )));
        }
        let version = r.read_u16_le()?;
        if version != VIEW_CHECKPOINT_VERSION {
            return Err(QueryError::Validation(format!(
                "unsupported AXVW version: {version}"
            )));
        }
        let frame_id = FrameId::from_identity(r.read_identity()?);

        let aql_len = r.read_u32_le()? as usize;
        let aql_bytes = r.read_slice(aql_len)?;
        let aql = std::str::from_utf8(aql_bytes)
            .map_err(|_| QueryError::Validation("invalid UTF-8 in AXVW AQL".to_owned()))?
            .to_owned();

        let vo_len = r.read_u32_le()? as usize;
        r.checked_capacity(vo_len, 4)?;
        let mut var_order = Vec::with_capacity(vo_len);
        for _ in 0..vo_len {
            let len = r.read_u32_le()? as usize;
            let vb = r.read_slice(len)?;
            let name = std::str::from_utf8(vb)
                .map_err(|_| QueryError::Validation("invalid UTF-8 in AXVW var_order".to_owned()))?
                .to_owned();
            var_order.push(name);
        }

        let closure_len = r.read_u32_le()? as usize;
        r.checked_capacity(closure_len, 4)?;
        let mut last_closure = CausalBitmap::new();
        for _ in 0..closure_len {
            last_closure.insert(SeqId(r.read_u32_le()?));
        }

        let sup_len = r.read_u32_le()? as usize;
        r.checked_capacity(sup_len, 4)?;
        let mut last_superseded = CausalBitmap::new();
        for _ in 0..sup_len {
            last_superseded.insert(SeqId(r.read_u32_le()?));
        }

        let ast = parse_aql(&aql)?;
        let ir = lower_to_ir(&ast)?;
        let LogicalPlan::HypergraphQuery(query) = ir else {
            return Err(QueryError::Validation(
                "AXVW query is not a FIND hypergraph query".to_owned(),
            ));
        };
        let IrProjection::Vars(ref proj_vars) = query.projection else {
            return Err(QueryError::Validation(
                "AXVW projection must be variable list".to_owned(),
            ));
        };
        if !matches!(query.frame, IrFrameExpr::Named(_)) {
            return Err(QueryError::Validation(
                "AXVW query must target a single named frame".to_owned(),
            ));
        }
        if query.order_by.is_some() || query.limit.is_some() {
            return Err(QueryError::Validation(
                "AXVW query cannot specify ORDER BY or LIMIT".to_owned(),
            ));
        }
        let vo_set: std::collections::BTreeSet<&str> =
            var_order.iter().map(String::as_str).collect();
        if vo_set.len() != var_order.len()
            || vo_set.len() != query.all_vars.len()
            || !query.all_vars.iter().all(|v| vo_set.contains(v.as_str()))
        {
            return Err(QueryError::Validation(
                "AXVW var_order does not match query variables".to_owned(),
            ));
        }
        let columns = proj_vars.clone();
        let proj_indices: Vec<usize> = columns
            .iter()
            .map(|name| {
                var_order.iter().position(|v| v == name).ok_or_else(|| {
                    QueryError::Validation(format!("projected var '{name}' missing in var_order"))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut pushed_filters = Vec::new();
        let mut post_filters = Vec::new();
        for f in &query.filters {
            if matches!(f.rhs, IrFilterRhs::Const(_)) {
                pushed_filters.push(f.clone());
            } else {
                post_filters.push(f.clone());
            }
        }

        let pat_count = r.read_u32_le()? as usize;
        if pat_count != query.patterns.len() {
            return Err(QueryError::Validation(
                "AXVW pattern count does not match AQL".to_owned(),
            ));
        }
        let mut active_by_pattern = Vec::with_capacity(pat_count);
        let mut cached_tries = Vec::with_capacity(pat_count);
        for pat in &query.patterns {
            let sb_len = r.read_u32_le()? as usize;
            let sb = r.read_slice(sb_len)?;
            let (syms, _) = decode_symbol_table_block(sb)?;
            let ab_len = r.read_u32_le()? as usize;
            let ab = r.read_slice(ab_len)?;
            let (assertions, _) = decode_assertion_block(ab, &syms)?;
            let mut map = BTreeMap::new();
            for a in assertions {
                map.insert(a.aid, a);
            }
            cached_tries.push(PatternTrie::from_assertions(
                map.values(),
                pat,
                &var_order,
                &pushed_filters,
            ));
            active_by_pattern.push(map);
        }

        let row_count = r.read_u32_le()? as usize;
        r.checked_capacity(row_count, 12)?;
        let mut rows = BTreeMap::new();
        for _ in 0..row_count {
            let cols = r.read_u32_le()? as usize;
            if cols != columns.len() {
                return Err(QueryError::Validation(format!(
                    "AXVW row column count {cols} does not match projection length {}",
                    columns.len()
                )));
            }
            r.checked_capacity(cols, 1)?;
            let mut row = Vec::with_capacity(cols);
            for _ in 0..cols {
                row.push(decode_atom(&mut r)?);
            }
            let mult = r.read_i64_le()?;
            rows.insert(row, mult);
        }
        r.finish_exact()?;

        Ok(Self {
            aql,
            frame_id,
            query,
            var_order,
            pushed_filters,
            post_filters,
            proj_indices,
            columns,
            last_closure,
            last_superseded,
            // Force AssertionId reconciliation on first refresh after loading a checkpoint.
            index_epoch: None,
            active_by_pattern,
            cached_tries,
            rows,
        })
    }

    /// Atomically persists this view's `.axview` checkpoint inside `vfs`.
    pub fn save_checkpoint<V: Vfs>(&self, vfs: &V, filename: &str) -> Result<(), QueryError> {
        let bytes = self.encode_checkpoint()?;
        let tmp = format!("{filename}.tmp");
        vfs.write_all(&tmp, &bytes)?;
        vfs.sync_file(&tmp)?;
        vfs.rename(&tmp, filename)?;
        vfs.sync_dir()?;
        Ok(())
    }

    /// Loads and CRC32C-verifies an `.axview` checkpoint from `vfs`.
    pub fn load_checkpoint<V: Vfs>(vfs: &V, filename: &str) -> Result<Self, QueryError> {
        let bytes = vfs.read_all(filename)?;
        Self::decode_checkpoint(&bytes)
    }
}

/// Net group updates emitted by a single [`IncrementalAggView::refresh`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AggDelta {
    pub updated_groups: Vec<Vec<Atom>>,
    pub removed_groups: Vec<Vec<Atom>>,
    pub delta_assertions_processed: usize,
}

#[derive(Debug, Clone)]
enum AggAccumulator {
    Count,
    Sum {
        sum_i128: i128,
        u64_count: u64,
        f64_values: BTreeMap<CanonicalF64, i64>,
    },
    Avg {
        int_sum_i128: i128,
        int_count: u64,
        f64_values: BTreeMap<CanonicalF64, i64>,
    },
    Min(BTreeMap<Atom, i64>),
    Max(BTreeMap<Atom, i64>),
}

impl AggAccumulator {
    fn new(func: AggFunc) -> Self {
        match func {
            AggFunc::Count => Self::Count,
            AggFunc::Sum => Self::Sum {
                sum_i128: 0,
                u64_count: 0,
                f64_values: BTreeMap::new(),
            },
            AggFunc::Avg => Self::Avg {
                int_sum_i128: 0,
                int_count: 0,
                f64_values: BTreeMap::new(),
            },
            AggFunc::Min => Self::Min(BTreeMap::new()),
            AggFunc::Max => Self::Max(BTreeMap::new()),
        }
    }

    fn apply(&mut self, val: &Atom, delta: i64) {
        if delta == 0 {
            return;
        }
        let d_i128 = i128::from(delta);
        match self {
            Self::Count => {}
            Self::Sum {
                sum_i128,
                u64_count,
                f64_values,
            } => match val {
                Atom::Lit(Literal::Int64(v)) => {
                    *sum_i128 = sum_i128.saturating_add(i128::from(*v).saturating_mul(d_i128));
                }
                Atom::Lit(Literal::UInt64(v)) => {
                    *sum_i128 = sum_i128.saturating_add(i128::from(*v).saturating_mul(d_i128));
                    if delta >= 0 {
                        *u64_count = u64_count.saturating_add(delta as u64);
                    } else {
                        *u64_count = u64_count.saturating_sub(delta.unsigned_abs());
                    }
                }
                Atom::Lit(Literal::Float64(v)) => update_multiset(f64_values, *v, delta),
                _ => {}
            },
            Self::Avg {
                int_sum_i128,
                int_count,
                f64_values,
            } => match val {
                Atom::Lit(Literal::Int64(v)) => {
                    *int_sum_i128 =
                        int_sum_i128.saturating_add(i128::from(*v).saturating_mul(d_i128));
                    adjust_u64_count(int_count, delta);
                }
                Atom::Lit(Literal::UInt64(v)) => {
                    *int_sum_i128 =
                        int_sum_i128.saturating_add(i128::from(*v).saturating_mul(d_i128));
                    adjust_u64_count(int_count, delta);
                }
                Atom::Lit(Literal::Float64(v)) => update_multiset(f64_values, *v, delta),
                _ => {}
            },
            Self::Min(map) | Self::Max(map) => update_multiset(map, val.clone(), delta),
        }
    }

    fn finalize(&self, group_count: i64) -> Atom {
        match self {
            Self::Count => Atom::uint64(group_count.max(0) as u64),
            Self::Sum {
                sum_i128,
                u64_count,
                f64_values,
            } => {
                if !f64_values.is_empty() {
                    let f_sum: f64 = f64_values.iter().map(|(v, &c)| v.get() * c as f64).sum();
                    Atom::float64(*sum_i128 as f64 + f_sum)
                } else if *u64_count > 0 {
                    if let Ok(u) = u64::try_from(*sum_i128) {
                        Atom::uint64(u)
                    } else if let Ok(i) = i64::try_from(*sum_i128) {
                        Atom::int64(i)
                    } else {
                        Atom::float64(*sum_i128 as f64)
                    }
                } else if let Ok(i) = i64::try_from(*sum_i128) {
                    Atom::int64(i)
                } else if *sum_i128 > i128::from(i64::MAX) {
                    Atom::int64(i64::MAX)
                } else {
                    Atom::int64(i64::MIN)
                }
            }
            Self::Avg {
                int_sum_i128,
                int_count,
                f64_values,
            } => {
                let f_count: u64 = f64_values.values().copied().map(|c| c.max(0) as u64).sum();
                let total = int_count.saturating_add(f_count);
                if total == 0 {
                    Atom::Lit(Literal::Null)
                } else {
                    let f_sum: f64 = f64_values.iter().map(|(v, &c)| v.get() * c as f64).sum();
                    Atom::float64((*int_sum_i128 as f64 + f_sum) / total as f64)
                }
            }
            Self::Min(map) => map
                .first_key_value()
                .map(|(k, _)| k.clone())
                .unwrap_or(Atom::Lit(Literal::Null)),
            Self::Max(map) => map
                .last_key_value()
                .map(|(k, _)| k.clone())
                .unwrap_or(Atom::Lit(Literal::Null)),
        }
    }
}

fn adjust_u64_count(counter: &mut u64, delta: i64) {
    if delta >= 0 {
        *counter = counter.saturating_add(delta as u64);
    } else {
        *counter = counter.saturating_sub(delta.unsigned_abs());
    }
}

fn update_multiset<K: Ord>(map: &mut BTreeMap<K, i64>, key: K, delta: i64) {
    let next = map.get(&key).copied().unwrap_or(0).saturating_add(delta);
    if next <= 0 {
        map.remove(&key);
    } else {
        map.insert(key, next);
    }
}

#[derive(Debug, Clone)]
struct AggGroupState {
    count: i64,
    accs: Vec<AggAccumulator>,
}

/// Continuous DBSP/Z-set incremental **grouped & ungrouped aggregate** view anchored to a
/// single `FrameId`. Supports `COUNT`, `SUM`, `AVG`, `MIN`, and `MAX` under insertions,
/// supersessions, and retractions without catastrophic float cancellation or full scans.
#[derive(Debug, Clone)]
pub struct IncrementalAggView {
    frame_id: FrameId,
    query: IrHypergraphQuery,
    var_order: Vec<String>,
    pushed_filters: Vec<IrFilter>,
    post_filters: Vec<IrFilter>,
    columns: Vec<String>,
    is_ungrouped: bool,
    /// Compact projection indices fed from `step_pattern_tries`.
    proj_indices: Vec<usize>,
    /// Indices inside the compact projected row for each group key.
    group_pos: Vec<usize>,
    /// Output items with column indices remapped into the compact projected row.
    items: Vec<GroupedProjItem>,
    /// Aggregate templates `(func, compact_col_pos)` aligned with `AggGroupState::accs`.
    agg_specs: Vec<(AggFunc, usize)>,
    /// Map output `GroupedProjItem::Agg` item index -> `agg_specs` index.
    item_agg_slot: Vec<Option<usize>>,
    last_closure: CausalBitmap,
    last_superseded: CausalBitmap,
    index_epoch: Option<(u64, u64)>,
    active_by_pattern: Vec<BTreeMap<AssertionId, Assertion>>,
    cached_tries: Vec<PatternTrie>,
    groups: BTreeMap<Vec<Atom>, AggGroupState>,
}

impl IncrementalAggView {
    /// Parses, optimizes, and materializes an initial [`IncrementalAggView`] over `engine`.
    pub fn create<V: Vfs>(engine: &AxiomEngine<V>, aql: &str) -> Result<Self, QueryError> {
        let ast = parse_aql(aql)?;
        let ir = lower_to_ir(&ast)?;
        let LogicalPlan::HypergraphQuery(query) = ir else {
            return Err(QueryError::Validation(
                "IncrementalAggView requires a FIND aggregate query".to_owned(),
            ));
        };
        let frame_id = match query.frame {
            IrFrameExpr::Named(fid) => fid,
            _ => {
                return Err(QueryError::Validation(
                    "IncrementalAggView currently targets a single named Frame".to_owned(),
                ));
            }
        };
        if query.order_by.is_some() || query.limit.is_some() {
            return Err(QueryError::Validation(
                "IncrementalAggView does not support ORDER BY or LIMIT".to_owned(),
            ));
        }

        let plan = plan_query(engine, &query)?;
        let var_order = plan.var_order;
        let pushed_filters = plan.pushed_filters;
        let post_filters = plan.post_filters;

        let mut proj_indices: Vec<usize> = Vec::new();
        let intern_col = |raw_idx: usize, proj: &mut Vec<usize>| -> usize {
            if let Some(pos) = proj.iter().position(|&c| c == raw_idx) {
                pos
            } else {
                proj.push(raw_idx);
                proj.len() - 1
            }
        };

        let mut columns = Vec::new();
        let mut group_pos = Vec::new();
        let mut items = Vec::new();
        let mut agg_specs: Vec<(AggFunc, usize)> = Vec::new();
        let mut item_agg_slot: Vec<Option<usize>> = Vec::new();
        let is_ungrouped;

        match &query.projection {
            IrProjection::Vars(_) => {
                return Err(QueryError::Validation(
                    "IncrementalAggView requires aggregate or GROUP BY projections (use IncrementalView for unaggregated queries)"
                        .to_owned(),
                ));
            }
            IrProjection::Aggregates(aggs) => {
                is_ungrouped = true;
                for (func, name) in aggs {
                    let raw_idx = var_order
                        .iter()
                        .position(|v| v == name)
                        .expect("validated aggregate var present");
                    let c_pos = intern_col(raw_idx, &mut proj_indices);
                    let slot = agg_specs.len();
                    agg_specs.push((*func, c_pos));
                    columns.push(format!("{func:?}({name})"));
                    items.push(GroupedProjItem::Agg(*func, c_pos));
                    item_agg_slot.push(Some(slot));
                }
            }
            IrProjection::Grouped {
                group_vars,
                items: proj_items,
            } => {
                is_ungrouped = false;
                for g in group_vars {
                    let raw_idx = var_order
                        .iter()
                        .position(|v| v == g)
                        .expect("validated group var present");
                    group_pos.push(intern_col(raw_idx, &mut proj_indices));
                }
                for item in proj_items {
                    match item {
                        ProjectionItem::Var(v) => {
                            let k_idx = group_vars
                                .iter()
                                .position(|g| g == v)
                                .expect("validated group key var");
                            columns.push(v.clone());
                            items.push(GroupedProjItem::GroupKey(k_idx));
                            item_agg_slot.push(None);
                        }
                        ProjectionItem::Agg { func, var } => {
                            let raw_idx = var_order
                                .iter()
                                .position(|v| v == var)
                                .expect("validated aggregate var present");
                            let c_pos = intern_col(raw_idx, &mut proj_indices);
                            let slot = agg_specs.len();
                            agg_specs.push((*func, c_pos));
                            columns.push(format!("{func:?}({var})"));
                            items.push(GroupedProjItem::Agg(*func, c_pos));
                            item_agg_slot.push(Some(slot));
                        }
                    }
                }
            }
        }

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

        let mut groups: BTreeMap<Vec<Atom>, AggGroupState> = BTreeMap::new();
        for batch in &batches {
            for row in batch.project_rows(&proj_indices) {
                apply_agg_row(&group_pos, &agg_specs, &row, 1, &mut groups);
            }
        }

        Ok(Self {
            frame_id,
            query,
            var_order,
            pushed_filters,
            post_filters,
            columns,
            is_ungrouped,
            proj_indices,
            group_pos,
            items,
            agg_specs,
            item_agg_slot,
            last_closure,
            last_superseded,
            index_epoch: Some(engine.index().epoch()),
            active_by_pattern,
            cached_tries,
            groups,
        })
    }

    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    pub fn groups_len(&self) -> usize {
        if self.is_ungrouped {
            1
        } else {
            self.groups.len()
        }
    }

    /// Returns the materialized aggregate rows deterministically sorted by group key.
    pub fn rows(&self) -> Vec<Vec<Atom>> {
        if self.is_ungrouped {
            let empty_key = Vec::new();
            let row = match self.groups.get(&empty_key) {
                Some(state) => self.materialize_group(&empty_key, state),
                None => self
                    .agg_specs
                    .iter()
                    .map(|(func, _)| AggAccumulator::new(*func).finalize(0))
                    .collect(),
            };
            return vec![row];
        }
        self.groups
            .iter()
            .map(|(key, state)| self.materialize_group(key, state))
            .collect()
    }

    fn materialize_group(&self, key: &[Atom], state: &AggGroupState) -> Vec<Atom> {
        let mut row = Vec::with_capacity(self.items.len());
        for (i, item) in self.items.iter().enumerate() {
            match item {
                GroupedProjItem::GroupKey(k_idx) => row.push(key[*k_idx].clone()),
                GroupedProjItem::Agg(_, _) => {
                    let slot = self.item_agg_slot[i].expect("agg slot present");
                    row.push(state.accs[slot].finalize(state.count));
                }
            }
        }
        row
    }

    /// Incrementally refreshes all affected groups in **O(Δ)** using causal bitmap deltas.
    pub fn refresh<V: Vfs>(&mut self, engine: &AxiomEngine<V>) -> Result<AggDelta, QueryError> {
        let (cur_closure, cur_superseded) = engine.frame_bitmaps(self.frame_id)?;
        let cur_epoch = Some(engine.index().epoch());
        let (ins_assertions, del_assertions) = collect_frame_deltas(
            engine,
            self.frame_id,
            &self.query.patterns,
            &self.active_by_pattern,
            &self.last_closure,
            &self.last_superseded,
            self.index_epoch,
            cur_closure,
            cur_superseded,
            cur_epoch,
        );

        let delta_assertions_processed = ins_assertions.len() + del_assertions.len();
        if delta_assertions_processed == 0 {
            self.last_closure = cur_closure.clone();
            self.last_superseded = cur_superseded.clone();
            self.index_epoch = cur_epoch;
            return Ok(AggDelta {
                updated_groups: Vec::new(),
                removed_groups: Vec::new(),
                delta_assertions_processed: 0,
            });
        }

        let net_delta = step_pattern_tries(
            &self.query.patterns,
            &self.var_order,
            &self.pushed_filters,
            &self.post_filters,
            &self.proj_indices,
            &ins_assertions,
            &del_assertions,
            &mut self.active_by_pattern,
            &mut self.cached_tries,
        );

        let mut touched_keys = std::collections::BTreeSet::new();
        for (row, delta) in net_delta {
            if delta == 0 {
                continue;
            }
            let key = apply_agg_row(
                &self.group_pos,
                &self.agg_specs,
                &row,
                delta,
                &mut self.groups,
            );
            touched_keys.insert(key);
        }

        let mut updated_groups = Vec::new();
        let mut removed_groups = Vec::new();
        if self.is_ungrouped && !touched_keys.is_empty() {
            updated_groups.push(self.rows().into_iter().next().expect("ungrouped row"));
        } else {
            for key in touched_keys {
                match self.groups.get(&key) {
                    Some(state) => updated_groups.push(self.materialize_group(&key, state)),
                    None => removed_groups.push(key),
                }
            }
        }

        self.last_closure = cur_closure.clone();
        self.last_superseded = cur_superseded.clone();
        self.index_epoch = cur_epoch;

        Ok(AggDelta {
            updated_groups,
            removed_groups,
            delta_assertions_processed,
        })
    }
}

fn apply_agg_row(
    group_pos: &[usize],
    agg_specs: &[(AggFunc, usize)],
    row: &[Atom],
    delta: i64,
    groups: &mut BTreeMap<Vec<Atom>, AggGroupState>,
) -> Vec<Atom> {
    let key: Vec<Atom> = group_pos.iter().map(|&idx| row[idx].clone()).collect();
    let state = groups.entry(key.clone()).or_insert_with(|| AggGroupState {
        count: 0,
        accs: agg_specs
            .iter()
            .map(|(func, _)| AggAccumulator::new(*func))
            .collect(),
    });
    state.count = state.count.saturating_add(delta);
    for (acc, &(_, c_pos)) in state.accs.iter_mut().zip(agg_specs.iter()) {
        acc.apply(&row[c_pos], delta);
    }
    if state.count <= 0 {
        groups.remove(&key);
    }
    key
}

#[allow(clippy::too_many_arguments)]
fn collect_frame_deltas<V: Vfs>(
    engine: &AxiomEngine<V>,
    frame_id: FrameId,
    patterns: &[crate::ir::IrPattern],
    active_by_pattern: &[BTreeMap<AssertionId, Assertion>],
    last_closure: &CausalBitmap,
    last_superseded: &CausalBitmap,
    last_epoch: Option<(u64, u64)>,
    cur_closure: &CausalBitmap,
    cur_superseded: &CausalBitmap,
    cur_epoch: Option<(u64, u64)>,
) -> (Vec<Assertion>, Vec<Assertion>) {
    let valid_at = engine.get_frame(frame_id).and_then(|f| f.valid_at);
    let mut ins_assertions = Vec::new();
    let mut del_assertions = Vec::new();

    if cur_epoch != last_epoch {
        let mut active_now: BTreeMap<AssertionId, &Assertion> = BTreeMap::new();
        for seq in cur_closure.difference_iter(cur_superseded) {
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
            active_now.insert(aid, a);
        }

        let mut seen_ins = std::collections::BTreeSet::new();
        let mut seen_del = std::collections::BTreeSet::new();
        for (p_idx, pat) in patterns.iter().enumerate() {
            for (&aid, a) in &active_by_pattern[p_idx] {
                if !active_now.contains_key(&aid) && seen_del.insert(aid) {
                    del_assertions.push(a.clone());
                }
            }
            for (&aid, &a) in &active_now {
                if assertion_matches_constants(a, pat)
                    && !active_by_pattern[p_idx].contains_key(&aid)
                    && seen_ins.insert(aid)
                {
                    ins_assertions.push(a.clone());
                }
            }
        }
    } else {
        for seq in cur_closure.difference_iter(last_closure) {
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

        for seq in cur_superseded.difference_iter(last_superseded) {
            if !last_closure.contains(seq) || last_superseded.contains(seq) {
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
    }
    (ins_assertions, del_assertions)
}

#[allow(clippy::too_many_arguments)]
fn step_pattern_tries(
    patterns: &[crate::ir::IrPattern],
    var_order: &[String],
    pushed_filters: &[IrFilter],
    post_filters: &[IrFilter],
    proj_indices: &[usize],
    ins_assertions: &[Assertion],
    del_assertions: &[Assertion],
    active_by_pattern: &mut [BTreeMap<AssertionId, Assertion>],
    cached_tries: &mut [PatternTrie],
) -> BTreeMap<Vec<Atom>, i64> {
    let p_count = patterns.len();
    let mut net_delta: BTreeMap<Vec<Atom>, i64> = BTreeMap::new();

    for p_idx in 0..p_count {
        let pat = &patterns[p_idx];
        let mut ins_tuples = Vec::new();
        let mut ins_raw = Vec::new();
        for a in ins_assertions {
            if assertion_matches_constants(a, pat) && !active_by_pattern[p_idx].contains_key(&a.aid)
            {
                let single = PatternTuples::from_single(a, pat, var_order, pushed_filters);
                if !single.counts.is_empty() {
                    let single_trie = PatternTrie::from_tuples(&single);
                    let raw =
                        wcoj_with_cached_tries(cached_tries, p_idx, &single_trie, var_order.len());
                    apply_delta_rows(
                        var_order,
                        proj_indices,
                        post_filters,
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
        for a in del_assertions {
            if assertion_matches_constants(a, pat) && active_by_pattern[p_idx].contains_key(&a.aid)
            {
                let single = PatternTuples::from_single(a, pat, var_order, pushed_filters);
                if !single.counts.is_empty() {
                    let single_trie = PatternTrie::from_tuples(&single);
                    let raw =
                        wcoj_with_cached_tries(cached_tries, p_idx, &single_trie, var_order.len());
                    apply_delta_rows(
                        var_order,
                        proj_indices,
                        post_filters,
                        &raw,
                        -1,
                        &mut net_delta,
                    );
                    del_tuples.push(single);
                }
                del_raw.push(a.clone());
            }
        }

        for dt in &del_tuples {
            for (tuple, &mult) in &dt.counts {
                for _ in 0..mult {
                    cached_tries[p_idx].remove_tuple(tuple);
                }
            }
        }
        for it in &ins_tuples {
            for (tuple, &mult) in &it.counts {
                for _ in 0..mult {
                    cached_tries[p_idx].insert_tuple(tuple);
                }
            }
        }
        for a in del_raw {
            active_by_pattern[p_idx].remove(&a.aid);
        }
        for a in ins_raw {
            active_by_pattern[p_idx].insert(a.aid, a);
        }
    }

    net_delta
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
            batch.apply_filter(f);
        }
        for row in batch.project_rows(proj_indices) {
            *net_delta.entry(row).or_insert(0) += sign;
        }
    }
}
