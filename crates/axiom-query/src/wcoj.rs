//! Worst-Case Optimal Join (WCOJ) engine using prefix tries and galloping
//! Leapfrog multi-way sorted intersection.

use std::collections::BTreeMap;

use axiom_core::{Assertion, AssertionOp, Atom, FrameStack, RoleId};
use axiom_engine::AxiomEngine;
use axiom_storage::Vfs;

use crate::ast::CompareOp;
use crate::error::QueryError;
use crate::ir::{IrFilter, IrFilterRhs, IrFrameExpr, IrHypergraphQuery, IrPattern};

/// Evaluates a single comparison predicate over canonical total-ordered [`Atom`]s.
#[inline]
pub fn eval_compare(lhs: &Atom, op: CompareOp, rhs: &Atom) -> bool {
    match op {
        CompareOp::Eq => lhs == rhs,
        CompareOp::Neq => lhs != rhs,
        CompareOp::Lt => lhs < rhs,
        CompareOp::LtEq => lhs <= rhs,
        CompareOp::Gt => lhs > rhs,
        CompareOp::GtEq => lhs >= rhs,
    }
}

/// Executes a full WCOJ hypergraph pattern match over `engine`, returning rows aligned
/// with `var_order`.
pub fn execute_wcoj<V: Vfs>(
    engine: &AxiomEngine<V>,
    query: &IrHypergraphQuery,
    var_order: &[String],
    local_filters: &[IrFilter],
) -> Result<Vec<Vec<Atom>>, QueryError> {
    let mut pattern_rows = Vec::with_capacity(query.patterns.len());
    for pat in &query.patterns {
        let assertions = fetch_matching_assertions(engine, &query.frame, pat)?;
        pattern_rows.push(extract_pattern_tuples(
            assertions.into_iter(),
            pat,
            var_order,
            local_filters,
        ));
    }
    Ok(run_leapfrog_join(&pattern_rows, var_order.len()))
}

/// Executes WCOJ where pattern `fixed_idx` is constrained to a single assertion `fixed_assertion`
/// and every other pattern reads from `other_assertions[p_idx]` (used by semi-naive
/// differential view refresh in `differential.rs`).
pub fn wcoj_with_fixed_pattern(
    patterns: &[IrPattern],
    var_order: &[String],
    local_filters: &[IrFilter],
    fixed_idx: usize,
    fixed_assertion: &Assertion,
    other_assertions: &[Vec<Assertion>],
) -> Vec<Vec<Atom>> {
    let mut pattern_rows = Vec::with_capacity(patterns.len());
    for (p_idx, pat) in patterns.iter().enumerate() {
        let rows = if p_idx == fixed_idx {
            if !assertion_matches_constants(fixed_assertion, pat) {
                return Vec::new();
            }
            extract_pattern_tuples(
                std::iter::once(fixed_assertion),
                pat,
                var_order,
                local_filters,
            )
        } else {
            extract_pattern_tuples(
                other_assertions[p_idx].iter(),
                pat,
                var_order,
                local_filters,
            )
        };
        if rows.counts.is_empty() {
            return Vec::new();
        }
        pattern_rows.push(rows);
    }
    run_leapfrog_join(&pattern_rows, var_order.len())
}

/// Executes WCOJ directly against incrementally cached [`PatternTuples`], replacing only
/// `fixed_idx` with a single-assertion delta tuple set (zero full-pattern re-extraction!).
pub fn wcoj_with_cached_tuples(
    cached_patterns: &[PatternTuples],
    fixed_idx: usize,
    fixed_tuple: &PatternTuples,
    var_count: usize,
) -> Vec<Vec<Atom>> {
    if fixed_tuple.counts.is_empty()
        || cached_patterns
            .iter()
            .enumerate()
            .any(|(i, p)| i != fixed_idx && p.counts.is_empty())
    {
        return Vec::new();
    }
    let refs: Vec<&PatternTuples> = cached_patterns
        .iter()
        .enumerate()
        .map(|(i, p)| if i == fixed_idx { fixed_tuple } else { p })
        .collect();
    run_leapfrog_join_refs(&refs, var_count)
}

/// Fetches active assertions matching `pat`'s `kind` and constant role bindings under `frame`.
pub fn fetch_matching_assertions<'a, V: Vfs>(
    engine: &'a AxiomEngine<V>,
    frame: &IrFrameExpr,
    pat: &IrPattern,
) -> Result<Vec<&'a Assertion>, QueryError> {
    match frame {
        IrFrameExpr::Named(fid) => {
            let (closure, superseded) = engine.frame_bitmaps(*fid)?;
            let valid_at = engine.get_frame(*fid).and_then(|f| f.valid_at);
            Ok(fetch_from_single_frame(
                engine, closure, superseded, valid_at, pat,
            ))
        }
        IrFrameExpr::At {
            frame: fid,
            valid_at,
        } => {
            let (closure, superseded) = engine.frame_bitmaps(*fid)?;
            Ok(fetch_from_single_frame(
                engine,
                closure,
                superseded,
                Some(*valid_at),
                pat,
            ))
        }
        IrFrameExpr::Overlay(fids) => {
            let mut stack = FrameStack::new(fids[0]);
            for &fid in &fids[1..] {
                stack = stack.push(fid);
            }
            let candidates = if let Some((role, atom)) = pat.constants.first() {
                engine.project_stack_hypergraph(&stack, *role, atom, None)?
            } else {
                engine.stack_active_assertions(&stack, None)?
            };
            Ok(candidates
                .into_iter()
                .filter(|a| assertion_matches_constants(a, pat))
                .collect())
        }
    }
}

fn fetch_from_single_frame<'a, V: Vfs>(
    engine: &'a AxiomEngine<V>,
    closure: &axiom_index::CausalBitmap,
    superseded: &axiom_index::CausalBitmap,
    valid_at: Option<i64>,
    pat: &IrPattern,
) -> Vec<&'a Assertion> {
    let mut out = Vec::new();
    if let Some((best_role, best_atom)) = pat.constants.iter().min_by_key(|(r, a)| {
        engine
            .index()
            .incidence
            .lookup_kind_role_atom(pat.kind, *r, a)
            .map_or(0, |s| s.len())
    }) {
        if let Some(cands) = engine
            .index()
            .incidence
            .lookup_kind_role_atom(pat.kind, *best_role, best_atom)
        {
            for &aid in cands {
                let Some(seq) = engine.index().causal.seq_of(aid) else {
                    continue;
                };
                if !closure.contains(seq) || superseded.contains(seq) {
                    continue;
                }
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
                if assertion_matches_constants(a, pat) {
                    out.push(a);
                }
            }
        }
    } else {
        for seq in closure.difference_iter(superseded) {
            let Some(aid) = engine.index().causal.aid_of(seq) else {
                continue;
            };
            let Some(a) = engine.get_assertion(aid) else {
                continue;
            };
            if a.op != AssertionOp::Assert || a.kind != pat.kind {
                continue;
            }
            if let Some(t) = valid_at
                && !a.t_valid.contains(t)
            {
                continue;
            }
            out.push(a);
        }
    }
    out
}

pub fn assertion_matches_constants(a: &Assertion, pat: &IrPattern) -> bool {
    if a.kind != pat.kind || a.op != AssertionOp::Assert {
        return false;
    }
    for (role, expected) in &pat.constants {
        if a.bindings.get(role) != Some(expected) {
            return false;
        }
    }
    true
}

/// Tuple projection of a single pattern onto the global variable order.
#[derive(Debug, Clone)]
pub struct PatternTuples {
    /// Global variable indices in `var_order` bound by this pattern, sorted ascending.
    pub var_positions: Vec<usize>,
    /// Multiplicity count per distinct projected value tuple.
    pub counts: BTreeMap<Vec<Atom>, usize>,
}

impl PatternTuples {
    /// Extracts a single-assertion [`PatternTuples`] projection matching `pat` and `local_filters`.
    pub fn from_single(
        assertion: &Assertion,
        pat: &IrPattern,
        var_order: &[String],
        local_filters: &[IrFilter],
    ) -> Self {
        extract_pattern_tuples(std::iter::once(assertion), pat, var_order, local_filters)
    }

    /// Builds [`PatternTuples`] from an iterator of assertions matching `pat`.
    pub fn from_assertions<'a>(
        assertions: impl Iterator<Item = &'a Assertion>,
        pat: &IrPattern,
        var_order: &[String],
        local_filters: &[IrFilter],
    ) -> Self {
        extract_pattern_tuples(assertions, pat, var_order, local_filters)
    }

    /// Incrementally merges `delta` tuple counts into this cached set.
    pub fn insert_tuples(&mut self, delta: &PatternTuples) {
        for (tuple, &mult) in &delta.counts {
            *self.counts.entry(tuple.clone()).or_insert(0) += mult;
        }
    }

    /// Incrementally decrements `delta` tuple counts from this cached set.
    pub fn remove_tuples(&mut self, delta: &PatternTuples) {
        for (tuple, &mult) in &delta.counts {
            if let Some(cur) = self.counts.get_mut(tuple) {
                if *cur <= mult {
                    self.counts.remove(tuple);
                } else {
                    *cur -= mult;
                }
            }
        }
    }
}

fn extract_pattern_tuples<'a>(
    assertions: impl Iterator<Item = &'a Assertion>,
    pat: &IrPattern,
    var_order: &[String],
    local_filters: &[IrFilter],
) -> PatternTuples {
    let mut pos_by_name: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, name) in var_order.iter().enumerate() {
        pos_by_name.insert(name.as_str(), i);
    }

    let mut role_to_pos: Vec<(RoleId, usize)> = pat
        .vars
        .iter()
        .map(|(r, name)| (*r, pos_by_name[name.as_str()]))
        .collect();
    role_to_pos.sort_by_key(|(_, pos)| *pos);

    let mut unique_positions: Vec<usize> = Vec::new();
    for &(_, pos) in &role_to_pos {
        if unique_positions.last().copied() != Some(pos) {
            unique_positions.push(pos);
        }
    }

    // Collect local constant filters relevant to this pattern's bound variables.
    let pat_filters: Vec<(usize, CompareOp, &Atom)> = local_filters
        .iter()
        .filter_map(|f| {
            let IrFilterRhs::Const(ref rhs) = f.rhs else {
                return None;
            };
            let gpos = *pos_by_name.get(f.var.as_str())?;
            let local_idx = unique_positions.iter().position(|&p| p == gpos)?;
            Some((local_idx, f.op, rhs))
        })
        .collect();

    let mut counts: BTreeMap<Vec<Atom>, usize> = BTreeMap::new();
    'outer: for a in assertions {
        let mut tuple: Vec<Atom> = Vec::with_capacity(unique_positions.len());
        let mut last_pos: Option<usize> = None;
        for &(role, gpos) in &role_to_pos {
            let Some(val) = a.bindings.get(&role) else {
                continue 'outer;
            };
            if last_pos == Some(gpos) {
                // Self-join inside a single assertion: both roles must bind equal atoms.
                if tuple.last() != Some(val) {
                    continue 'outer;
                }
            } else {
                tuple.push(val.clone());
                last_pos = Some(gpos);
            }
        }
        // Apply pushed-down local filters immediately.
        if !pat_filters
            .iter()
            .all(|&(idx, op, rhs)| eval_compare(&tuple[idx], op, rhs))
        {
            continue;
        }
        *counts.entry(tuple).or_insert(0) += 1;
    }

    PatternTuples {
        var_positions: unique_positions,
        counts,
    }
}

/// Trie node holding sorted distinct child keys at one variable level.
#[derive(Debug, Clone)]
struct TrieLevel {
    sorted_keys: Vec<Atom>,
    children: Vec<TrieNode>,
}

#[derive(Debug, Clone)]
enum TrieNode {
    Branch(TrieLevel),
    Leaf(usize),
}

impl TrieLevel {
    fn empty() -> Self {
        Self {
            sorted_keys: Vec::new(),
            children: Vec::new(),
        }
    }

    fn from_counts(counts: &BTreeMap<Vec<Atom>, usize>, depth: usize) -> Self {
        let mut grouped: BTreeMap<Atom, Vec<(&[Atom], usize)>> = BTreeMap::new();
        for (tuple, &mult) in counts {
            grouped
                .entry(tuple[depth].clone())
                .or_default()
                .push((tuple.as_slice(), mult));
        }
        let mut sorted_keys = Vec::with_capacity(grouped.len());
        let mut children = Vec::with_capacity(grouped.len());
        for (key, entries) in grouped {
            sorted_keys.push(key);
            if depth + 1 == entries[0].0.len() {
                let total_mult: usize = entries.iter().map(|(_, m)| *m).sum();
                children.push(TrieNode::Leaf(total_mult));
            } else {
                let mut sub: BTreeMap<Vec<Atom>, usize> = BTreeMap::new();
                for (t, m) in entries {
                    *sub.entry(t.to_vec()).or_insert(0) += m;
                }
                children.push(TrieNode::Branch(TrieLevel::from_counts(&sub, depth + 1)));
            }
        }
        Self {
            sorted_keys,
            children,
        }
    }

    fn insert(&mut self, tuple: &[Atom], depth: usize) {
        let key = &tuple[depth];
        let is_leaf = depth + 1 == tuple.len();
        match self.sorted_keys.binary_search(key) {
            Ok(idx) => match &mut self.children[idx] {
                TrieNode::Leaf(mult) => *mult += 1,
                TrieNode::Branch(next) => next.insert(tuple, depth + 1),
            },
            Err(idx) => {
                self.sorted_keys.insert(idx, key.clone());
                if is_leaf {
                    self.children.insert(idx, TrieNode::Leaf(1));
                } else {
                    let mut next = TrieLevel::empty();
                    next.insert(tuple, depth + 1);
                    self.children.insert(idx, TrieNode::Branch(next));
                }
            }
        }
    }

    fn remove(&mut self, tuple: &[Atom], depth: usize) -> bool {
        let key = &tuple[depth];
        let Ok(idx) = self.sorted_keys.binary_search(key) else {
            return false;
        };
        let (removed, prune) = match &mut self.children[idx] {
            TrieNode::Leaf(mult) => {
                if *mult <= 1 {
                    (true, true)
                } else {
                    *mult -= 1;
                    (true, false)
                }
            }
            TrieNode::Branch(next) => {
                let removed = next.remove(tuple, depth + 1);
                (removed, next.sorted_keys.is_empty())
            }
        };
        if prune {
            self.sorted_keys.remove(idx);
            self.children.remove(idx);
        }
        removed
    }
}

/// Mutable sorted prefix trie storing projected tuples for a single hypergraph pattern.
#[derive(Debug, Clone)]
pub struct PatternTrie {
    var_positions: Vec<usize>,
    root: TrieLevel,
    total_tuples: usize,
}

impl PatternTrie {
    pub fn new(var_positions: Vec<usize>) -> Self {
        Self {
            var_positions,
            root: TrieLevel::empty(),
            total_tuples: 0,
        }
    }

    /// Builds a [`PatternTrie`] directly from an iterator of matching assertions.
    pub fn from_assertions<'a>(
        assertions: impl Iterator<Item = &'a Assertion>,
        pat: &IrPattern,
        var_order: &[String],
        local_filters: &[IrFilter],
    ) -> Self {
        let tuples = extract_pattern_tuples(assertions, pat, var_order, local_filters);
        Self::from_tuples(&tuples)
    }

    /// Builds a [`PatternTrie`] from a [`PatternTuples`] projection.
    pub fn from_tuples(tuples: &PatternTuples) -> Self {
        let total_tuples: usize = tuples.counts.values().sum();
        let root = if tuples.counts.is_empty() || tuples.var_positions.is_empty() {
            TrieLevel::empty()
        } else {
            TrieLevel::from_counts(&tuples.counts, 0)
        };
        Self {
            var_positions: tuples.var_positions.clone(),
            root,
            total_tuples,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.total_tuples == 0
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.total_tuples
    }

    #[inline]
    pub fn var_positions(&self) -> &[usize] {
        &self.var_positions
    }

    /// Inserts a single tuple into the trie in `O(depth * log degree)`.
    pub fn insert_tuple(&mut self, tuple: &[Atom]) {
        if self.var_positions.is_empty() {
            if tuple.is_empty() {
                self.total_tuples += 1;
            }
            return;
        }
        if tuple.is_empty() {
            return;
        }
        self.root.insert(tuple, 0);
        self.total_tuples += 1;
    }

    /// Decrements a tuple's multiplicity and prunes empty branches bottom-up.
    pub fn remove_tuple(&mut self, tuple: &[Atom]) -> bool {
        if self.var_positions.is_empty() {
            if tuple.is_empty() && self.total_tuples > 0 {
                self.total_tuples -= 1;
                return true;
            }
            return false;
        }
        if tuple.is_empty() {
            return false;
        }
        let removed = self.root.remove(tuple, 0);
        if removed {
            self.total_tuples = self.total_tuples.saturating_sub(1);
        }
        removed
    }
}

/// Executes WCOJ directly against incrementally maintained [`PatternTrie`]s, swapping
/// only `fixed_idx` with `fixed_trie` — zero cloning or trie rebuilding.
pub fn wcoj_with_cached_tries(
    cached_tries: &[PatternTrie],
    fixed_idx: usize,
    fixed_trie: &PatternTrie,
    var_count: usize,
) -> Vec<Vec<Atom>> {
    if var_count == 0
        || fixed_trie.is_empty()
        || cached_tries
            .iter()
            .enumerate()
            .any(|(i, t)| i != fixed_idx && t.is_empty())
    {
        return Vec::new();
    }
    let refs: Vec<&PatternTrie> = cached_tries
        .iter()
        .enumerate()
        .map(|(i, t)| if i == fixed_idx { fixed_trie } else { t })
        .collect();
    run_leapfrog_on_tries(&refs, var_count)
}

fn run_leapfrog_join(pattern_rows: &[PatternTuples], var_count: usize) -> Vec<Vec<Atom>> {
    let refs: Vec<&PatternTuples> = pattern_rows.iter().collect();
    run_leapfrog_join_refs(&refs, var_count)
}

fn run_leapfrog_join_refs(pattern_rows: &[&PatternTuples], var_count: usize) -> Vec<Vec<Atom>> {
    if var_count == 0 || pattern_rows.iter().any(|p| p.counts.is_empty()) {
        return Vec::new();
    }

    let tries: Vec<PatternTrie> = pattern_rows
        .iter()
        .map(|p| PatternTrie::from_tuples(p))
        .collect();
    let refs: Vec<&PatternTrie> = tries.iter().collect();
    run_leapfrog_on_tries(&refs, var_count)
}

fn run_leapfrog_on_tries(tries: &[&PatternTrie], var_count: usize) -> Vec<Vec<Atom>> {
    if var_count == 0 || tries.iter().any(|t| t.is_empty()) {
        return Vec::new();
    }

    // Map each global variable depth to the patterns containing it + their local depth.
    let mut vars_in_patterns: Vec<Vec<(usize, usize)>> = vec![Vec::new(); var_count];
    for (p_idx, trie) in tries.iter().enumerate() {
        for (local_depth, &gpos) in trie.var_positions.iter().enumerate() {
            vars_in_patterns[gpos].push((p_idx, local_depth));
        }
    }

    let mut out = Vec::new();
    let mut current_binding: Vec<Atom> = Vec::with_capacity(var_count);
    let mut active_levels: Vec<Option<&TrieLevel>> = tries.iter().map(|t| Some(&t.root)).collect();
    let mut leaf_mults: Vec<usize> = tries
        .iter()
        .map(|t| {
            if t.var_positions.is_empty() {
                t.total_tuples
            } else {
                1
            }
        })
        .collect();

    leapfrog_recurse(
        0,
        var_count,
        &vars_in_patterns,
        &mut active_levels,
        &mut leaf_mults,
        &mut current_binding,
        &mut out,
    );
    out
}

fn leapfrog_recurse<'a>(
    depth: usize,
    var_count: usize,
    vars_in_patterns: &[Vec<(usize, usize)>],
    active_levels: &mut [Option<&'a TrieLevel>],
    leaf_mults: &mut [usize],
    current_binding: &mut Vec<Atom>,
    out: &mut Vec<Vec<Atom>>,
) {
    if depth == var_count {
        let total_mult = leaf_mults.iter().copied().product::<usize>();
        for _ in 0..total_mult {
            out.push(current_binding.clone());
        }
        return;
    }

    let participating = &vars_in_patterns[depth];
    if participating.is_empty() {
        return;
    }

    let mut slices: Vec<&[Atom]> = Vec::with_capacity(participating.len());
    for &(p_idx, _) in participating {
        let Some(level) = active_levels[p_idx] else {
            return;
        };
        slices.push(&level.sorted_keys);
    }

    let candidates = leapfrog_intersect(&slices);
    for key in candidates {
        // Save previous state only for participating patterns.
        let mut saved: Vec<(usize, Option<&'a TrieLevel>, usize)> =
            Vec::with_capacity(participating.len());
        for &(p_idx, _) in participating {
            let level = active_levels[p_idx].expect("active level present");
            saved.push((p_idx, Some(level), leaf_mults[p_idx]));
            let pos = level
                .sorted_keys
                .binary_search(&key)
                .expect("intersected key exists");
            match &level.children[pos] {
                TrieNode::Branch(next_level) => active_levels[p_idx] = Some(next_level),
                TrieNode::Leaf(mult) => {
                    active_levels[p_idx] = None;
                    leaf_mults[p_idx] = *mult;
                }
            }
        }

        current_binding.push(key);
        leapfrog_recurse(
            depth + 1,
            var_count,
            vars_in_patterns,
            active_levels,
            leaf_mults,
            current_binding,
            out,
        );
        current_binding.pop();

        for (p_idx, prev_level, prev_mult) in saved {
            active_levels[p_idx] = prev_level;
            leaf_mults[p_idx] = prev_mult;
        }
    }
}

/// Galloping Leapfrog multi-way intersection over sorted, deduplicated [`Atom`] slices.
pub fn leapfrog_intersect(slices: &[&[Atom]]) -> Vec<Atom> {
    if slices.is_empty() || slices.iter().any(|s| s.is_empty()) {
        return Vec::new();
    }
    if slices.len() == 1 {
        return slices[0].to_vec();
    }

    let mut ordered: Vec<&[Atom]> = slices.to_vec();
    ordered.sort_by_key(|s| s.len());
    let mut cursors = vec![0usize; ordered.len()];
    let mut result = Vec::new();

    while cursors[0] < ordered[0].len() {
        let mut target = &ordered[0][cursors[0]];
        let mut matched_all = true;

        for idx in 1..ordered.len() {
            let slice = ordered[idx];
            let next_pos = gallop_seek(slice, cursors[idx], target);
            if next_pos >= slice.len() {
                return result;
            }
            cursors[idx] = next_pos;
            if &slice[next_pos] != target {
                target = &slice[next_pos];
                // Advance cursor 0 straight to the new max key.
                let new_c0 = gallop_seek(ordered[0], cursors[0] + 1, target);
                if new_c0 >= ordered[0].len() {
                    return result;
                }
                cursors[0] = new_c0;
                matched_all = false;
                break;
            }
        }

        if matched_all {
            result.push(target.clone());
            cursors[0] += 1;
            for c in &mut cursors[1..] {
                *c += 1;
            }
        }
    }
    result
}

/// Exponential galloping search returning the smallest index `>= start` where `slice[i] >= target`.
fn gallop_seek(slice: &[Atom], start: usize, target: &Atom) -> usize {
    if start >= slice.len() {
        return slice.len();
    }
    if &slice[start] >= target {
        return start;
    }
    let mut step = 1usize;
    let mut lo = start;
    let mut hi = start + step;
    while hi < slice.len() && &slice[hi] < target {
        lo = hi;
        step *= 2;
        hi = start.saturating_add(step);
    }
    let end = hi.min(slice.len());
    lo + slice[lo..end].partition_point(|x| x < target)
}
