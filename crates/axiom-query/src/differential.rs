//! Continuous differential incremental views maintained as Z-sets (`row -> +multiplicity`)
//! and refreshed in **O(Δ)** via `CausalBitmap::difference_iter`, incrementally cached
//! [`PatternTuples`], and exact telescoping semi-naive WCOJ evaluation.

use std::collections::BTreeMap;

use axiom_codec::{
    ByteReader, ByteWriter, SymbolTable, crc32c, decode_assertion_block, decode_atom,
    decode_symbol_table_block, encode_assertion_block, encode_atom, encode_symbol_table_block,
};
use axiom_core::{Assertion, AssertionId, AssertionOp, Atom, FrameId};
use axiom_engine::AxiomEngine;
use axiom_index::{CausalBitmap, SeqId};
use axiom_storage::Vfs;

pub const VIEW_CHECKPOINT_MAGIC: [u8; 4] = *b"AXVW";
pub const VIEW_CHECKPOINT_VERSION: u16 = 1;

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
        let valid_at = engine.get_frame(self.frame_id).and_then(|f| f.valid_at);

        let mut ins_assertions = Vec::new();
        let mut del_assertions = Vec::new();

        if cur_epoch != self.index_epoch {
            // Index was rebuilt (compaction/GC/schema change/checkpoint reload):
            // reconcile directly by stable AssertionId instead of dense SeqId bitmaps.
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
            for (p_idx, pat) in self.query.patterns.iter().enumerate() {
                for (&aid, a) in &self.active_by_pattern[p_idx] {
                    if !active_now.contains_key(&aid) && seen_del.insert(aid) {
                        del_assertions.push(a.clone());
                    }
                }
                for (&aid, &a) in &active_now {
                    if assertion_matches_constants(a, pat)
                        && !self.active_by_pattern[p_idx].contains_key(&aid)
                        && seen_ins.insert(aid)
                    {
                        ins_assertions.push(a.clone());
                    }
                }
            }
        } else {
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
        }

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
                if assertion_matches_constants(a, pat)
                    && !self.active_by_pattern[p_idx].contains_key(&a.aid)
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
