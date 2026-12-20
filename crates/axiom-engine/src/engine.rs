//! Durable embedded `AxiomEngine<V: Vfs>` uniting storage, multi-axis indexing,
//! Frame Algebra, projections, and Axiom 1–10 enforcement.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use axiom_cache::{BufferPool, PoolStats};
use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, AxiomError, CausalFrontier, CherryPickReport,
    DocumentProjection, Frame, FrameDiff, FrameId, FrameStack, HlcClock, HlcTimestamp, Identity,
    KindId, LatticeOp, Literal, MergePreview, MergeReport, MetaRecord, PlannedResolution, PolicyId,
    PolicyTable, RebaseReport, ResolutionPolicy, RoleId, SequenceElem, SlotConflict, SlotKey,
    SlotKeySpec, SlotSchemaRegistry, TimelineEntry, ValidInterval, VisibilityScope, is_meta_kind,
    kind_seq_elem, materialize_rga, role_seq_after, role_seq_id, role_seq_value,
};
use axiom_index::{CausalBitmap, DistanceMetric, MultiAxisIndex};
use axiom_storage::{
    CompactionReport, DEFAULT_BLOB_CHUNK_SIZE, DEFAULT_INLINE_BLOB_THRESHOLD, FrameDescriptor,
    OsVfs, RecoveredWalOp, StorageError, StorageManager, Vfs,
};

use crate::config::EngineConfig;
use crate::error::EngineError;

/// Cached incremental causal state per `Frame` powered by copy-on-write [`CausalBitmap`].
#[derive(Debug, Clone, Default)]
struct FrameCache {
    closure: CausalBitmap,
    superseded: CausalBitmap,
    frontier_tips: BTreeSet<AssertionId>,
}

struct StackBitmaps<'a> {
    layer_caches: Vec<&'a FrameCache>,
    effective_valid: Option<i64>,
    combined: CausalBitmap,
    combined_superseded: CausalBitmap,
}

/// Dual-strata storage summary separating hot active frontier state from cold history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DualStrataStats {
    pub hot_active_assertions: usize,
    pub cold_historical_assertions: usize,
    pub total_assertions: usize,
    pub live_frames: usize,
    pub pinned_frames: usize,
}

/// Result returned by Frame-aware nearest-neighbor embedding search ([`AxiomEngine::project_nearest`]).
#[derive(Debug, Clone, PartialEq)]
pub struct NearestMatch {
    pub aid: AssertionId,
    pub entity: Option<Identity>,
    pub score: f32,
}

/// Summary returned by Axiom 10 ephemeral-frame garbage collection ([`AxiomEngine::gc_compact`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GcReport {
    pub reclaimed_assertions: usize,
    pub retained_assertions: usize,
    pub removed_segments: usize,
    pub new_segment_id: Option<u64>,
}

/// Lightweight snapshot handed to an ephemeral-frame transaction at `begin_tx()`.
#[derive(Debug, Clone)]
pub struct FrameTxSnapshot {
    pub parent_frame: FrameId,
    pub closure: CausalBitmap,
    pub superseded: CausalBitmap,
    pub frontier_tips: BTreeSet<AssertionId>,
    pub valid_at: Option<i64>,
    pub policy: PolicyId,
    pub subject_role: RoleId,
    pub clock_snapshot: HlcClock,
}

/// Prepared ephemeral transaction submitted to [`AxiomEngine::commit_tx_wave`].
#[derive(Debug, Clone)]
pub struct TxWaveItem {
    pub parent_frame: FrameId,
    pub actor: Identity,
    pub staged: Vec<Assertion>,
}

/// Commit receipt returned for an accepted transaction inside a group-commit wave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxCommitReceipt {
    pub parent_frame: FrameId,
    pub committed_assertions: Vec<AssertionId>,
    pub resolution_assertions: Vec<AssertionId>,
    pub coexisting_conflicts: Vec<SlotConflict>,
}

/// Durable, crash-safe embedded Causal Hyper-Fabric storage engine.
#[derive(Debug)]
pub struct AxiomEngine<V: Vfs> {
    config: EngineConfig,
    storage: StorageManager<V>,
    buffer_pool: BufferPool<V>,
    main_frame: FrameId,
    default_policy: PolicyId,
    clock: HlcClock,
    assertions: BTreeMap<AssertionId, Assertion>,
    frames: BTreeMap<FrameId, Frame>,
    frame_caches: BTreeMap<FrameId, FrameCache>,
    index: MultiAxisIndex,
    /// Assertions committed to WAL that have not yet been sealed into an immutable `.axseg`.
    unsealed_assertions: Vec<AssertionId>,
    slots: SlotSchemaRegistry,
    policies: PolicyTable,
}

impl AxiomEngine<OsVfs> {
    /// Opens or creates an Axiom database backed by a real OS directory.
    pub fn open_path(path: impl AsRef<Path>, config: EngineConfig) -> Result<Self, EngineError> {
        let vfs = OsVfs::open(path)?;
        Self::open(vfs, config)
    }

    /// Strictly read-only open against an existing OS directory (no creation, `.tmp` deletion,
    /// or WAL truncation).
    pub fn open_path_readonly(
        path: impl AsRef<Path>,
        config: EngineConfig,
    ) -> Result<Self, EngineError> {
        let vfs = OsVfs::open(path)?;
        Self::open_readonly(vfs, config)
    }
}

impl<V: Vfs> AxiomEngine<V> {
    /// Opens or creates an Axiom database over any [`Vfs`] backend (`OsVfs` or `MemVfs`).
    pub fn open(vfs: V, config: EngineConfig) -> Result<Self, EngineError> {
        let (storage, recovered) = StorageManager::open_or_create(vfs.clone(), config.db_id)?;
        Self::from_storage(vfs, config, storage, recovered)
    }

    /// Strictly read-only open over any [`Vfs`] backend (never mutates manifest, `.tmp`, or WAL).
    pub fn open_readonly(vfs: V, config: EngineConfig) -> Result<Self, EngineError> {
        let (storage, recovered) = StorageManager::open_readonly(vfs.clone(), config.db_id)?;
        Self::from_storage(vfs, config, storage, recovered)
    }

    fn from_storage(
        vfs: V,
        config: EngineConfig,
        storage: StorageManager<V>,
        recovered: axiom_storage::RecoveredStorage,
    ) -> Result<Self, EngineError> {
        let main_frame = FrameId::from_label("frame:main");
        let default_policy = PolicyId::from_label("policy:default");
        let buffer_pool = BufferPool::new(vfs, config.cache_budget_bytes);

        let mut assertions = BTreeMap::new();
        let mut frames = BTreeMap::new();
        let mut unsealed_assertions = Vec::new();
        let mut max_ts: Option<HlcTimestamp> = None;

        let mut slots = SlotSchemaRegistry::default();
        let mut policies = PolicyTable::default();
        policies.define(
            default_policy,
            config.workload_profile.default_resolution_policy(),
        );
        let mut index = MultiAxisIndex::new();

        // 1. Load immutable sealed segments.
        for seg in recovered.segments {
            for assertion in seg.assertions {
                max_ts = Some(max_ts.map_or(assertion.t_assert, |m| m.max(assertion.t_assert)));
                index.insert(&assertion, &slots);
                assertions.insert(assertion.aid, assertion);
            }
        }

        // 2. Restore manifest frames (or bootstrap Main frame on fresh DB) and seed caches.
        for desc in recovered.manifest.frames {
            frames.insert(desc.fid, desc.into_frame());
        }
        frames.entry(main_frame).or_insert_with(|| Frame {
            fid: main_frame,
            base: None,
            cut: CausalFrontier::empty(),
            overlay: BTreeSet::new(),
            valid_at: None,
            policy: default_policy,
            read_only: false,
        });
        let mut frame_caches = BTreeMap::new();
        for (&fid, frame) in &frames {
            frame_caches.insert(fid, build_frame_cache(&index, frame));
        }

        // 3. Replay WAL operations in strict chronological LSN order.
        for op in recovered.replayed_ops {
            match op {
                RecoveredWalOp::FrameCreate(desc) => {
                    let fid = desc.fid;
                    let frame = desc.into_frame();
                    let cache = build_frame_cache(&index, &frame);
                    frames.entry(fid).or_insert(frame);
                    frame_caches.entry(fid).or_insert(cache);
                }
                RecoveredWalOp::FrameFork(fork) => {
                    let base_cache = frame_caches
                        .get(&fork.base)
                        .ok_or(AxiomError::FrameNotFound(fork.base))?
                        .clone();
                    let cut = CausalFrontier::from_tips(base_cache.frontier_tips.iter().copied());
                    let frame = Frame {
                        fid: fork.fid,
                        base: Some(fork.base),
                        cut,
                        overlay: BTreeSet::new(),
                        valid_at: fork.valid_at,
                        policy: fork.policy,
                        read_only: fork.read_only,
                    };
                    frames.entry(fork.fid).or_insert(frame);
                    frame_caches.entry(fork.fid).or_insert(base_cache);
                }
                RecoveredWalOp::BatchCommit(batch) => {
                    let mut batch_ids = Vec::with_capacity(batch.assertions.len());
                    let mut apply_ids = Vec::with_capacity(batch.assertions.len());
                    for assertion in batch.assertions {
                        max_ts =
                            Some(max_ts.map_or(assertion.t_assert, |m| m.max(assertion.t_assert)));
                        let aid = assertion.aid;
                        if index.insert(&assertion, &slots) {
                            assertions.insert(aid, assertion);
                            unsealed_assertions.push(aid);
                        }
                        apply_ids.push(aid);
                        batch_ids.push(aid);
                    }
                    if let Some(frame) = frames.get_mut(&batch.frame_id) {
                        frame.overlay.extend(batch_ids);
                    } else {
                        return Err(EngineError::Core(AxiomError::FrameNotFound(batch.frame_id)));
                    }
                    if let Some(cache) = frame_caches.get_mut(&batch.frame_id) {
                        for aid in apply_ids {
                            if let Some(assertion) = assertions.get(&aid) {
                                apply_assertion_to_cache(&index, cache, assertion);
                            }
                        }
                    }
                }
                RecoveredWalOp::FrameMerge(merge) => {
                    let mut res_ids = Vec::with_capacity(merge.resolution_assertions.len());
                    for assertion in merge.resolution_assertions {
                        max_ts =
                            Some(max_ts.map_or(assertion.t_assert, |m| m.max(assertion.t_assert)));
                        let aid = assertion.aid;
                        if index.insert(&assertion, &slots) {
                            assertions.insert(aid, assertion);
                            unsealed_assertions.push(aid);
                        }
                        res_ids.push(aid);
                    }
                    if let Some(target) = frames.get_mut(&merge.target_id) {
                        target.overlay.extend(merge.imported_ids);
                        target.overlay.extend(res_ids);
                        let rebuilt = build_frame_cache(&index, target);
                        frame_caches.insert(merge.target_id, rebuilt);
                    } else {
                        return Err(EngineError::Core(AxiomError::FrameNotFound(
                            merge.target_id,
                        )));
                    }
                }
                RecoveredWalOp::FrameDrop(dropped_fid) => {
                    if dropped_fid != main_frame
                        && frames.get(&dropped_fid).is_some_and(|f| !f.read_only)
                    {
                        frames.remove(&dropped_fid);
                        frame_caches.remove(&dropped_fid);
                    }
                }
            }
        }

        // 4. Hydrate active homoiconic meta-assertions stored in `Main`.
        let mut hydrated_schema = false;
        let mut frame_policies = Vec::new();
        if let Some(main_cache) = frame_caches.get(&main_frame) {
            let mut active_meta: Vec<&Assertion> = main_cache
                .closure
                .difference_iter(&main_cache.superseded)
                .filter_map(|seq| {
                    let aid = index.causal.aid_of(seq)?;
                    let a = assertions.get(&aid)?;
                    is_meta_kind(a.kind).then_some(a)
                })
                .collect();
            active_meta.sort_by_key(|a| (a.t_assert, a.aid));
            for assertion in active_meta {
                if let Some(record) = MetaRecord::decode(assertion) {
                    match record {
                        MetaRecord::SlotSchema { kind, spec } => {
                            slots.register(kind, spec);
                            hydrated_schema = true;
                        }
                        MetaRecord::PolicyDef {
                            policy,
                            default_resolution,
                        } => {
                            policies.define(policy, default_resolution);
                        }
                        MetaRecord::PolicyOverride {
                            policy,
                            kind,
                            resolution,
                        } => {
                            policies.set_kind_override(policy, kind, resolution);
                        }
                        MetaRecord::FramePolicy { frame, policy } => {
                            frame_policies.push((frame, policy));
                        }
                    }
                }
            }
        }
        for (fid, policy) in frame_policies {
            if let Some(frame) = frames.get_mut(&fid) {
                frame.policy = policy;
            }
        }
        if hydrated_schema {
            index = MultiAxisIndex::rebuild_from_assertions(assertions.values(), &slots);
            frame_caches.clear();
            for (&fid, frame) in &frames {
                frame_caches.insert(fid, build_frame_cache(&index, frame));
            }
        }

        let mut clock = HlcClock::new(config.node_id);
        if let Some(ts) = max_ts {
            clock.observe(ts, ts.physical_ms);
        }

        Ok(Self {
            config,
            storage,
            buffer_pool,
            main_frame,
            default_policy,
            clock,
            assertions,
            frames,
            frame_caches,
            index,
            unsealed_assertions,
            slots,
            policies,
        })
    }

    pub const fn main_frame(&self) -> FrameId {
        self.main_frame
    }

    pub const fn default_policy(&self) -> PolicyId {
        self.default_policy
    }

    pub fn clock(&mut self) -> &mut HlcClock {
        &mut self.clock
    }

    pub fn get_frame(&self, fid: FrameId) -> Option<&Frame> {
        self.frames.get(&fid)
    }

    /// Iterates over all live frames (including `Main` and read-only pinned snapshots).
    pub fn frames_iter(&self) -> impl Iterator<Item = (&FrameId, &Frame)> {
        self.frames.iter()
    }

    pub fn get_assertion(&self, aid: AssertionId) -> Option<&Assertion> {
        self.assertions.get(&aid)
    }

    pub fn assertions_iter(&self) -> impl Iterator<Item = &Assertion> {
        self.assertions.values()
    }

    pub fn index(&self) -> &MultiAxisIndex {
        &self.index
    }

    pub fn vfs(&self) -> &V {
        self.storage.vfs()
    }

    pub fn segment_count(&self) -> usize {
        self.storage.manifest().segments.len()
    }

    pub fn unsealed_count(&self) -> usize {
        self.unsealed_assertions.len()
    }

    pub fn cache_stats(&self) -> PoolStats {
        self.buffer_pool.stats()
    }

    /// Returns read-only references to a frame's cached `(closure, superseded)` bitmaps in O(1).
    pub fn frame_bitmaps(
        &self,
        fid: FrameId,
    ) -> Result<(&CausalBitmap, &CausalBitmap), EngineError> {
        let cache = self
            .frame_caches
            .get(&fid)
            .ok_or(AxiomError::FrameNotFound(fid))?;
        Ok((&cache.closure, &cache.superseded))
    }

    /// Returns a dual-strata snapshot separating hot active frontier state from cold history.
    pub fn dual_strata_stats(&self) -> DualStrataStats {
        let mut hot = CausalBitmap::new();
        let mut pinned_frames = 0usize;
        for (&fid, frame) in &self.frames {
            if frame.read_only {
                pinned_frames += 1;
            }
            let cache = &self.frame_caches[&fid];
            for seq in cache.closure.difference_iter(&cache.superseded) {
                if let Some(aid) = self.index.causal.aid_of(seq)
                    && self.assertions[&aid].op == AssertionOp::Assert
                {
                    hot.insert(seq);
                }
            }
        }
        let hot_active_assertions = hot.len();
        let total_assertions = self.assertions.len();
        DualStrataStats {
            hot_active_assertions,
            cold_historical_assertions: total_assertions.saturating_sub(hot_active_assertions),
            total_assertions,
            live_frames: self.frames.len(),
            pinned_frames,
        }
    }

    /// Durably drops an ephemeral writable frame (rejecting `Main` and `read_only` pinned frames).
    /// Unreachable assertions exclusively owned by this frame can then be reclaimed by [`Self::gc_compact`].
    pub fn drop_frame(&mut self, fid: FrameId) -> Result<(), EngineError> {
        let frame = self
            .frames
            .get(&fid)
            .ok_or(AxiomError::FrameNotFound(fid))?;
        if fid == self.main_frame || frame.read_only {
            return Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(fid)));
        }
        self.storage.commit_frame_drop(fid)?;
        self.frames.remove(&fid);
        self.frame_caches.remove(&fid);
        // Retract any active FramePolicy meta-assertion for `fid` so a later recreate/reopen
        // with the same FrameId does not inherit a stale policy.
        let stale_policies: Vec<Assertion> = self
            .frame_caches
            .get(&self.main_frame)
            .map(|main_cache| {
                main_cache
                    .closure
                    .difference_iter(&main_cache.superseded)
                    .filter_map(|seq| {
                        let aid = self.index.causal.aid_of(seq)?;
                        let a = self.assertions.get(&aid)?;
                        if !is_meta_kind(a.kind) {
                            return None;
                        }
                        match MetaRecord::decode(a) {
                            Some(MetaRecord::FramePolicy { frame, .. }) if frame == fid => {
                                Some(a.clone())
                            }
                            _ => None,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !stale_policies.is_empty() {
            let mut retracts = Vec::with_capacity(stale_policies.len());
            for prior in stale_policies {
                let ts = self.next_hlc_after(&[prior.aid])?;
                let ret_aid = AssertionId::from_label(&format!(
                    "axiom:meta-drop:{}:{}:{}:{}",
                    ts.physical_ms,
                    ts.logical,
                    ts.node_id,
                    self.assertions.len() + retracts.len()
                ));
                let mut builder = Assertion::builder(
                    ret_aid,
                    prior.kind,
                    AssertionOp::Retract,
                    ts,
                    prior.provenance,
                )
                .supersede(prior.aid);
                for (role, atom) in &prior.bindings {
                    builder = builder.bind(*role, atom.clone());
                }
                retracts.push(builder.build()?);
            }
            self.append_batch(self.main_frame, &retracts)?;
        }
        Ok(())
    }

    /// **Axiom 10 Ephemeral-Frame GC & Compaction:** Retains strictly every assertion reachable
    /// from *any* live or pinned frame, reclaims unreachable assertions from dropped ephemeral
    /// frames, atomically compacts retained data into a single `.axseg` v2 Archetype segment,
    /// invalidates obsolete `BufferPool` entries, and rebuilds indexes/bitmaps cleanly.
    pub fn gc_compact(&mut self) -> Result<GcReport, EngineError> {
        let mut live_bitmap = CausalBitmap::new();
        for cache in self.frame_caches.values() {
            live_bitmap.union_with(&cache.closure);
        }

        let mut retained = Vec::with_capacity(live_bitmap.len());
        let mut retained_map = BTreeMap::new();
        for seq in live_bitmap.iter() {
            if let Some(aid) = self.index.causal.aid_of(seq)
                && let Some(assertion) = self.assertions.get(&aid)
            {
                retained.push(assertion.clone());
                retained_map.insert(aid, assertion.clone());
            }
        }

        let total_before = self.assertions.len();
        let retained_assertions = retained.len();
        let reclaimed_assertions = total_before.saturating_sub(retained_assertions);

        let frame_descs: Vec<FrameDescriptor> = self
            .frames
            .values()
            .map(FrameDescriptor::from_frame)
            .collect();
        let (new_segment_id, old_segments) =
            self.storage.replace_segments(&retained, frame_descs)?;
        for &old_id in &old_segments {
            self.buffer_pool.invalidate_segment(old_id);
        }

        self.assertions = retained_map;
        self.unsealed_assertions.clear();
        let next_gen = self.index.generation().wrapping_add(1).max(1);
        self.index = MultiAxisIndex::rebuild_from_assertions(self.assertions.values(), &self.slots);
        self.index.set_generation(next_gen);
        self.rebuild_all_frame_caches();

        let live_blobs = collect_live_blob_hashes(self.assertions.values());
        let _ = self.storage.blob_store().gc_sweep(&live_blobs)?;

        Ok(GcReport {
            reclaimed_assertions,
            retained_assertions,
            removed_segments: old_segments.len(),
            new_segment_id,
        })
    }

    /// Seals any pending unsealed assertions and atomically compacts multiple `.axseg`
    /// segments into a single unified `.axseg` v2 segment, invalidating obsolete
    /// `BufferPool` entries and sweeping unreferenced `.axblob` files.
    pub fn compact_segments(&mut self) -> Result<CompactionReport, EngineError> {
        if !self.unsealed_assertions.is_empty() {
            let _ = self.seal_segment()?;
        }

        let mut live_bitmap = CausalBitmap::new();
        for cache in self.frame_caches.values() {
            live_bitmap.union_with(&cache.closure);
        }

        let mut retained = Vec::with_capacity(live_bitmap.len());
        let mut retained_map = BTreeMap::new();
        for seq in live_bitmap.iter() {
            if let Some(aid) = self.index.causal.aid_of(seq)
                && let Some(assertion) = self.assertions.get(&aid)
            {
                retained.push(assertion.clone());
                retained_map.insert(aid, assertion.clone());
            }
        }

        let old_segments = self.storage.manifest().segments.clone();
        let frame_descs: Vec<FrameDescriptor> = self
            .frames
            .values()
            .map(FrameDescriptor::from_frame)
            .collect();
        let mut report = self.storage.compact_segments(&retained, frame_descs)?;
        if report.segments_before > 1 {
            for &old_id in &old_segments {
                self.buffer_pool.invalidate_segment(old_id);
            }
            if retained_map.len() != self.assertions.len() {
                self.assertions = retained_map;
                let next_gen = self.index.generation().wrapping_add(1).max(1);
                self.index =
                    MultiAxisIndex::rebuild_from_assertions(self.assertions.values(), &self.slots);
                self.index.set_generation(next_gen);
                self.rebuild_all_frame_caches();
            }
        }

        let live_blobs = collect_live_blob_hashes(self.assertions.values());
        let blob_gc = self.storage.blob_store().gc_sweep(&live_blobs)?;
        report.blobs_reclaimed = blob_gc.deleted_blobs;
        Ok(report)
    }

    /// Registers a declarative [`SlotKeySpec`] for `kind` and rebuilds indexes/caches.
    pub fn register_slot_key(&mut self, kind: KindId, spec: SlotKeySpec) {
        self.slots.register(kind, spec);
        let next_gen = self.index.generation().wrapping_add(1).max(1);
        self.index = MultiAxisIndex::rebuild_from_assertions(self.assertions.values(), &self.slots);
        self.index.set_generation(next_gen);
        self.rebuild_all_frame_caches();
    }

    pub fn define_policy(&mut self, policy_id: PolicyId, default_policy: ResolutionPolicy) {
        self.policies.define(policy_id, default_policy);
    }

    pub fn set_kind_policy(
        &mut self,
        policy_id: PolicyId,
        kind: KindId,
        resolution: ResolutionPolicy,
    ) {
        self.policies.set_kind_override(policy_id, kind, resolution);
    }

    pub fn set_frame_policy(&mut self, fid: FrameId, policy: PolicyId) -> Result<(), EngineError> {
        let frame = self
            .frames
            .get_mut(&fid)
            .ok_or(AxiomError::FrameNotFound(fid))?;
        frame.policy = policy;
        Ok(())
    }

    /// Captures an O(1) `Arc`-shared snapshot of `fid` for an ephemeral-frame transaction.
    pub fn snapshot_frame_tx(&self, fid: FrameId) -> Result<FrameTxSnapshot, EngineError> {
        let frame = self
            .frames
            .get(&fid)
            .ok_or(AxiomError::FrameNotFound(fid))?;
        if frame.read_only {
            return Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(fid)));
        }
        let cache = self.frame_caches[&fid].clone();
        Ok(FrameTxSnapshot {
            parent_frame: fid,
            closure: cache.closure,
            superseded: cache.superseded,
            frontier_tips: cache.frontier_tips,
            valid_at: frame.valid_at,
            policy: frame.policy,
            subject_role: self.slots.subject_role(),
            clock_snapshot: self.clock.clone(),
        })
    }

    /// Validates and commits a wave of ephemeral-frame transactions using **Hybrid Causal
    /// Concurrency Control**:
    /// - `Strict` slot conflicts abort *only* the offending transaction.
    /// - `LastWriteWins`, `Coexist`, and `Lattice` slots resolve deterministically.
    /// - All accepted transactions in the wave are persisted in **one WAL append + one `fsync`**.
    pub fn commit_tx_wave(
        &mut self,
        wave: Vec<TxWaveItem>,
    ) -> Vec<Result<TxCommitReceipt, EngineError>> {
        let mut results: Vec<Option<Result<TxCommitReceipt, EngineError>>> =
            std::iter::repeat_with(|| None).take(wave.len()).collect();
        let mut wave_assertions: BTreeMap<AssertionId, Assertion> = BTreeMap::new();
        let mut wave_frame_added: BTreeMap<FrameId, Vec<AssertionId>> = BTreeMap::new();
        let mut wave_frame_superseded: BTreeMap<FrameId, BTreeSet<AssertionId>> = BTreeMap::new();
        let mut temp_clock = self.clock.clone();

        let mut accepted_indices: Vec<usize> = Vec::new();
        let mut accepted_batches: Vec<(FrameId, Vec<Assertion>)> = Vec::new();
        let mut accepted_receipts: Vec<TxCommitReceipt> = Vec::new();
        let mut wal_entries = Vec::new();

        for (idx, item) in wave.into_iter().enumerate() {
            let (policy_id, valid_at) = match self.frames.get(&item.parent_frame) {
                None => {
                    results[idx] = Some(Err(EngineError::Core(AxiomError::FrameNotFound(
                        item.parent_frame,
                    ))));
                    continue;
                }
                Some(f) if f.read_only => {
                    results[idx] = Some(Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(
                        item.parent_frame,
                    ))));
                    continue;
                }
                Some(f) => (f.policy, f.valid_at),
            };
            if item.staged.is_empty() {
                results[idx] = Some(Ok(TxCommitReceipt {
                    parent_frame: item.parent_frame,
                    committed_assertions: Vec::new(),
                    resolution_assertions: Vec::new(),
                    coexisting_conflicts: Vec::new(),
                }));
                continue;
            }

            let cache = &self.frame_caches[&item.parent_frame];
            let prior_wave_added = wave_frame_added
                .get(&item.parent_frame)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let prior_wave_sup = wave_frame_superseded.get(&item.parent_frame);

            let mut tx_staged_map: BTreeMap<AssertionId, Assertion> = BTreeMap::new();
            let mut tx_superseded: BTreeSet<AssertionId> = BTreeSet::new();
            let mut tx_all_batch: Vec<Assertion> = Vec::new();
            let mut tx_committed_ids: Vec<AssertionId> = Vec::new();
            let mut tx_resolution_ids: Vec<AssertionId> = Vec::new();
            let mut tx_coexisting: Vec<SlotConflict> = Vec::new();
            let mut tx_clock = temp_clock.clone();
            let mut tx_error: Option<EngineError> = None;

            for assertion in &item.staged {
                if let Err(err) = assertion.validate_local() {
                    tx_error = Some(EngineError::Core(err));
                    break;
                }
                if self.assertions.contains_key(&assertion.aid)
                    || wave_assertions.contains_key(&assertion.aid)
                    || tx_staged_map.contains_key(&assertion.aid)
                {
                    tx_error = Some(EngineError::Core(AxiomError::DuplicateAssertion(
                        assertion.aid,
                    )));
                    break;
                }

                // Axiom 3 (causal closure) & Axiom 6 (strict HLC monotonicity).
                let mut parent_err = None;
                for parent_id in assertion.supersedes.iter().chain(assertion.causes.iter()) {
                    let in_parent_cache = self
                        .index
                        .causal
                        .seq_of(*parent_id)
                        .is_some_and(|s| cache.closure.contains(s));
                    let in_wave = prior_wave_added.contains(parent_id);
                    let in_tx = tx_staged_map.contains_key(parent_id);
                    if !in_parent_cache && !in_wave && !in_tx {
                        parent_err = Some(EngineError::Core(AxiomError::DanglingSupersession {
                            assertion: assertion.aid,
                            missing: *parent_id,
                        }));
                        break;
                    }
                    let parent_ts = tx_staged_map
                        .get(parent_id)
                        .map(|a| a.t_assert)
                        .or_else(|| wave_assertions.get(parent_id).map(|a| a.t_assert))
                        .or_else(|| self.index.causal.timestamp_of(*parent_id));
                    let Some(parent_ts) = parent_ts else {
                        parent_err =
                            Some(EngineError::Core(AxiomError::AssertionNotFound(*parent_id)));
                        break;
                    };
                    if assertion.t_assert <= parent_ts {
                        parent_err =
                            Some(EngineError::Core(AxiomError::NonMonotonicAssertionTime {
                                assertion: assertion.aid,
                                child_time: assertion.t_assert,
                                parent: *parent_id,
                                parent_time: parent_ts,
                            }));
                        break;
                    }
                }
                if let Some(err) = parent_err {
                    tx_error = Some(err);
                    break;
                }

                // Hybrid Causal Concurrency Control across committed + wave + tx state.
                let mut pending_res: Option<Assertion> = None;
                if assertion.op == AssertionOp::Assert {
                    let key = self.slots.slot_key_for(assertion);
                    if matches!(key, SlotKey::Keyed { .. }) {
                        let mut competing = Vec::new();
                        if let Some(cands) = self.index.slot.candidates_for(&key) {
                            for &cand_id in cands {
                                if assertion.supersedes.contains(&cand_id)
                                    || tx_superseded.contains(&cand_id)
                                    || prior_wave_sup.is_some_and(|s| s.contains(&cand_id))
                                {
                                    continue;
                                }
                                let Some(seq) = self.index.causal.seq_of(cand_id) else {
                                    continue;
                                };
                                if !cache.closure.contains(seq) || cache.superseded.contains(seq) {
                                    continue;
                                }
                                let existing = &self.assertions[&cand_id];
                                if existing.op == AssertionOp::Assert
                                    && intervals_conflict(
                                        existing.t_valid,
                                        assertion.t_valid,
                                        valid_at,
                                    )
                                {
                                    competing.push(cand_id);
                                }
                            }
                        }
                        for &cand_id in prior_wave_added {
                            if assertion.supersedes.contains(&cand_id)
                                || tx_superseded.contains(&cand_id)
                                || prior_wave_sup.is_some_and(|s| s.contains(&cand_id))
                            {
                                continue;
                            }
                            let existing = &wave_assertions[&cand_id];
                            if existing.op == AssertionOp::Assert
                                && self.slots.slot_key_for(existing) == key
                                && intervals_conflict(existing.t_valid, assertion.t_valid, valid_at)
                            {
                                competing.push(cand_id);
                            }
                        }
                        for (&cand_id, existing) in &tx_staged_map {
                            if assertion.supersedes.contains(&cand_id)
                                || tx_superseded.contains(&cand_id)
                            {
                                continue;
                            }
                            if existing.op == AssertionOp::Assert
                                && self.slots.slot_key_for(existing) == key
                                && intervals_conflict(existing.t_valid, assertion.t_valid, valid_at)
                            {
                                competing.push(cand_id);
                            }
                        }

                        if !competing.is_empty() {
                            competing.sort();
                            competing.dedup();
                            let conflict = SlotConflict {
                                kind: assertion.kind,
                                target_assertions: competing.clone(),
                                source_assertions: vec![assertion.aid],
                            };
                            match self.policies.resolve(policy_id, assertion.kind) {
                                ResolutionPolicy::Strict => {
                                    tx_error =
                                        Some(EngineError::Core(AxiomError::StrictSlotConflict {
                                            conflicts: vec![conflict],
                                        }));
                                    break;
                                }
                                ResolutionPolicy::Coexist => {
                                    tx_coexisting.push(conflict);
                                }
                                ResolutionPolicy::LastWriteWins => {
                                    let mut all_ids = competing;
                                    all_ids.push(assertion.aid);
                                    let lookup = |id: AssertionId| -> &Assertion {
                                        if id == assertion.aid {
                                            assertion
                                        } else if let Some(a) = tx_staged_map.get(&id) {
                                            a
                                        } else if let Some(a) = wave_assertions.get(&id) {
                                            a
                                        } else {
                                            &self.assertions[&id]
                                        }
                                    };
                                    let winner_id = all_ids
                                        .iter()
                                        .copied()
                                        .max_by_key(|&id| (lookup(id).t_assert, id))
                                        .expect("non-empty conflict set");
                                    let winner = lookup(winner_id);
                                    let w_bindings = winner.bindings.clone();
                                    let w_valid = winner.t_valid;
                                    let mut res_hlc = tx_clock.tick(tx_clock.current().physical_ms);
                                    for &pid in &all_ids {
                                        let pts = lookup(pid).t_assert;
                                        if res_hlc <= pts {
                                            res_hlc = tx_clock.observe(pts, res_hlc.physical_ms);
                                        }
                                    }
                                    let res_aid = AssertionId::for_merge_resolution(
                                        item.parent_frame,
                                        assertion.kind,
                                        &all_ids,
                                    );
                                    pending_res = Some(Assertion {
                                        aid: res_aid,
                                        kind: assertion.kind,
                                        op: AssertionOp::Assert,
                                        bindings: w_bindings,
                                        supersedes: all_ids.iter().copied().collect(),
                                        causes: all_ids.into_iter().collect(),
                                        t_valid: w_valid,
                                        t_assert: res_hlc,
                                        provenance: item.actor,
                                    });
                                }
                                ResolutionPolicy::Lattice(op) => {
                                    let mut all_ids = competing;
                                    all_ids.push(assertion.aid);
                                    let lookup = |id: AssertionId| -> &Assertion {
                                        if id == assertion.aid {
                                            assertion
                                        } else if let Some(a) = tx_staged_map.get(&id) {
                                            a
                                        } else if let Some(a) = wave_assertions.get(&id) {
                                            a
                                        } else {
                                            &self.assertions[&id]
                                        }
                                    };
                                    match compute_lattice_with_lookup(
                                        item.parent_frame,
                                        &key,
                                        &all_ids,
                                        op,
                                        item.actor,
                                        lookup,
                                        &mut tx_clock,
                                    ) {
                                        Ok(Some(res)) => pending_res = Some(res),
                                        Ok(None) => tx_coexisting.push(conflict),
                                        Err(err) => {
                                            tx_error = Some(err);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                tx_clock.observe(assertion.t_assert, assertion.t_assert.physical_ms);
                tx_superseded.extend(assertion.supersedes.iter().copied());
                tx_staged_map.insert(assertion.aid, assertion.clone());
                tx_all_batch.push(assertion.clone());
                tx_committed_ids.push(assertion.aid);

                if let Some(res) = pending_res {
                    tx_superseded.extend(res.supersedes.iter().copied());
                    tx_resolution_ids.push(res.aid);
                    tx_staged_map.insert(res.aid, res.clone());
                    tx_all_batch.push(res);
                }
            }

            if let Some(err) = tx_error {
                results[idx] = Some(Err(err));
                continue;
            }

            match axiom_storage::encode_batch_wal_entry(item.parent_frame, &tx_all_batch) {
                Ok(entry) => {
                    wal_entries.push(entry);
                    temp_clock = tx_clock;
                    let added_vec = wave_frame_added.entry(item.parent_frame).or_default();
                    for a in &tx_all_batch {
                        added_vec.push(a.aid);
                        wave_assertions.insert(a.aid, a.clone());
                    }
                    wave_frame_superseded
                        .entry(item.parent_frame)
                        .or_default()
                        .extend(tx_superseded);
                    accepted_indices.push(idx);
                    accepted_batches.push((item.parent_frame, tx_all_batch));
                    accepted_receipts.push(TxCommitReceipt {
                        parent_frame: item.parent_frame,
                        committed_assertions: tx_committed_ids,
                        resolution_assertions: tx_resolution_ids,
                        coexisting_conflicts: tx_coexisting,
                    });
                }
                Err(err) => {
                    results[idx] = Some(Err(EngineError::Storage(err)));
                }
            }
        }

        // Write-Before-Mutate: ONE WAL append + ONE fsync for the entire wave!
        if !wal_entries.is_empty() {
            if let Err(err) = self.storage.commit_wal_entries(wal_entries) {
                let err_msg = err.to_string();
                for idx in accepted_indices {
                    results[idx] = Some(Err(EngineError::Storage(
                        axiom_storage::StorageError::CorruptWal(err_msg.clone()),
                    )));
                }
                return results
                    .into_iter()
                    .map(|r| r.expect("every wave item has a result"))
                    .collect();
            }

            self.clock = temp_clock;
            for ((parent_frame, batch), (idx, receipt)) in accepted_batches
                .into_iter()
                .zip(accepted_indices.into_iter().zip(accepted_receipts))
            {
                let mut added_ids = Vec::with_capacity(batch.len());
                for assertion in &batch {
                    self.index.insert(assertion, &self.slots);
                    self.assertions.insert(assertion.aid, assertion.clone());
                    self.unsealed_assertions.push(assertion.aid);
                    added_ids.push(assertion.aid);
                }
                if let Some(frame) = self.frames.get_mut(&parent_frame) {
                    frame.overlay.extend(added_ids);
                }
                if let Some(cache) = self.frame_caches.get_mut(&parent_frame) {
                    for assertion in &batch {
                        apply_assertion_to_cache(&self.index, cache, assertion);
                    }
                }
                results[idx] = Some(Ok(receipt));
            }

            if let Err(seal_err) = self.maybe_auto_seal() {
                // WAL commit already succeeded durably; auto-seal errors do not rollback committed txs.
                let _ = seal_err;
            }
        }

        results
            .into_iter()
            .map(|r| r.expect("every wave item has a result"))
            .collect()
    }

    /// Durably persists a [`SlotKeySpec`] as a homoiconic meta-assertion in `Main`
    /// (superseding any prior active meta-assertion for `kind`) and rebuilds indexes.
    pub fn persist_slot_key(
        &mut self,
        kind: KindId,
        spec: SlotKeySpec,
    ) -> Result<AssertionId, EngineError> {
        let aid = self.append_meta_record(MetaRecord::SlotSchema {
            kind,
            spec: spec.clone(),
        })?;
        self.register_slot_key(kind, spec);
        Ok(aid)
    }

    /// Durably persists a default [`ResolutionPolicy`] for `policy_id` as a homoiconic
    /// meta-assertion in `Main` (superseding any prior definition for `policy_id`).
    pub fn persist_policy(
        &mut self,
        policy_id: PolicyId,
        default_policy: ResolutionPolicy,
    ) -> Result<AssertionId, EngineError> {
        let aid = self.append_meta_record(MetaRecord::PolicyDef {
            policy: policy_id,
            default_resolution: default_policy,
        })?;
        self.define_policy(policy_id, default_policy);
        Ok(aid)
    }

    /// Durably persists a per-`KindId` conflict-resolution override as a homoiconic
    /// meta-assertion in `Main` (superseding any prior override for `(policy_id, kind)`).
    pub fn persist_kind_policy(
        &mut self,
        policy_id: PolicyId,
        kind: KindId,
        resolution: ResolutionPolicy,
    ) -> Result<AssertionId, EngineError> {
        let aid = self.append_meta_record(MetaRecord::PolicyOverride {
            policy: policy_id,
            kind,
            resolution,
        })?;
        self.set_kind_policy(policy_id, kind, resolution);
        Ok(aid)
    }

    /// Durably persists a `Frame -> PolicyId` assignment as a homoiconic meta-assertion
    /// in `Main` (superseding any prior assignment for `fid`).
    pub fn persist_frame_policy(
        &mut self,
        fid: FrameId,
        policy: PolicyId,
    ) -> Result<AssertionId, EngineError> {
        let frame = self
            .frames
            .get(&fid)
            .ok_or(AxiomError::FrameNotFound(fid))?;
        if frame.read_only {
            return Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(fid)));
        }
        let aid = self.append_meta_record(MetaRecord::FramePolicy { frame: fid, policy })?;
        self.set_frame_policy(fid, policy)?;
        Ok(aid)
    }

    fn append_meta_record(&mut self, record: MetaRecord) -> Result<AssertionId, EngineError> {
        let provisional_ts = self.clock.tick(self.clock.current().physical_ms);
        let provisional_aid = AssertionId::from_label(&format!(
            "axiom:meta-tmp:{}:{}:{}",
            provisional_ts.physical_ms, provisional_ts.logical, provisional_ts.node_id
        ));
        let provisional =
            record
                .clone()
                .into_assertion(provisional_aid, provisional_ts, std::iter::empty())?;
        let slot_key = self.slots.slot_key_for(&provisional);
        let main_cache = &self.frame_caches[&self.main_frame];
        let mut prior_active = Vec::new();
        if let Some(cands) = self.index.slot.candidates_for(&slot_key) {
            for &cand_id in cands {
                if let Some(seq) = self.index.causal.seq_of(cand_id)
                    && main_cache.closure.contains(seq)
                    && !main_cache.superseded.contains(seq)
                    && self.assertions[&cand_id].op == AssertionOp::Assert
                {
                    prior_active.push(cand_id);
                }
            }
        }
        let ts = self.next_hlc_after(&prior_active)?;
        let aid = AssertionId::from_label(&format!(
            "axiom:meta:{}:{}:{}:{}",
            ts.physical_ms,
            ts.logical,
            ts.node_id,
            self.assertions.len()
        ));
        let assertion = record.into_assertion(aid, ts, prior_active)?;
        self.append(self.main_frame, assertion)?;
        Ok(aid)
    }

    /// Durably appends a single immutable `Assertion` to `frame_id`.
    pub fn append(&mut self, frame_id: FrameId, assertion: Assertion) -> Result<(), EngineError> {
        self.append_batch(frame_id, &[assertion])
    }

    /// Validates all assertions atomically against Axioms 1, 2, 3, 4, 6, 7, and 8,
    /// commits them to `.axwal` + `fsync` *before* mutating RAM, updates all indexes,
    /// and auto-seals an `.axseg` segment if `auto_seal_threshold` is reached.
    pub fn append_batch(
        &mut self,
        frame_id: FrameId,
        batch: &[Assertion],
    ) -> Result<(), EngineError> {
        if batch.is_empty() {
            return Ok(());
        }

        let (policy_id, valid_at) = {
            let frame = self
                .frames
                .get(&frame_id)
                .ok_or(AxiomError::FrameNotFound(frame_id))?;
            if frame.read_only {
                return Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(frame_id)));
            }
            (frame.policy, frame.valid_at)
        };

        let mut staged: BTreeMap<AssertionId, &Assertion> = BTreeMap::new();
        let mut staged_superseded: BTreeSet<AssertionId> = BTreeSet::new();

        for assertion in batch {
            assertion.validate_local()?;
            if self.assertions.contains_key(&assertion.aid) || staged.contains_key(&assertion.aid) {
                return Err(EngineError::Core(AxiomError::DuplicateAssertion(
                    assertion.aid,
                )));
            }

            let cache = &self.frame_caches[&frame_id];

            // Axiom 3 (causal closure) & Axiom 6 (strict HLC monotonicity) — O(1) bitmap check.
            for parent_id in assertion.supersedes.iter().chain(assertion.causes.iter()) {
                let in_frame = self
                    .index
                    .causal
                    .seq_of(*parent_id)
                    .is_some_and(|s| cache.closure.contains(s))
                    || staged.contains_key(parent_id);
                if !in_frame {
                    return Err(EngineError::Core(AxiomError::DanglingSupersession {
                        assertion: assertion.aid,
                        missing: *parent_id,
                    }));
                }
                let parent_ts = if let Some(s) = staged.get(parent_id) {
                    s.t_assert
                } else {
                    self.index
                        .causal
                        .timestamp_of(*parent_id)
                        .ok_or(AxiomError::AssertionNotFound(*parent_id))?
                };
                if assertion.t_assert <= parent_ts {
                    return Err(EngineError::Core(AxiomError::NonMonotonicAssertionTime {
                        assertion: assertion.aid,
                        child_time: assertion.t_assert,
                        parent: *parent_id,
                        parent_time: parent_ts,
                    }));
                }
            }

            // Axiom 8: Strict Slot-Key conflict check — O(1) per slot candidate via bitmaps.
            if assertion.op == AssertionOp::Assert
                && self.policies.resolve(policy_id, assertion.kind) == ResolutionPolicy::Strict
            {
                let key = self.slots.slot_key_for(assertion);
                if matches!(key, SlotKey::Keyed { .. }) {
                    let mut conflicts = Vec::new();
                    if let Some(cands) = self.index.slot.candidates_for(&key) {
                        for &cand_id in cands {
                            if assertion.supersedes.contains(&cand_id)
                                || staged_superseded.contains(&cand_id)
                            {
                                continue;
                            }
                            let Some(seq) = self.index.causal.seq_of(cand_id) else {
                                continue;
                            };
                            if !cache.closure.contains(seq) || cache.superseded.contains(seq) {
                                continue;
                            }
                            let existing = &self.assertions[&cand_id];
                            if existing.op != AssertionOp::Assert {
                                continue;
                            }
                            if let Some(t) = valid_at
                                && !existing.t_valid.contains(t)
                            {
                                continue;
                            }
                            if intervals_conflict(existing.t_valid, assertion.t_valid, valid_at) {
                                conflicts.push(cand_id);
                            }
                        }
                    }
                    // Also check earlier assertions in the same staged batch.
                    for (&cand_id, &cand) in &staged {
                        if assertion.supersedes.contains(&cand_id)
                            || staged_superseded.contains(&cand_id)
                            || cand.op != AssertionOp::Assert
                        {
                            continue;
                        }
                        if self.slots.slot_key_for(cand) == key
                            && intervals_conflict(cand.t_valid, assertion.t_valid, valid_at)
                        {
                            conflicts.push(cand_id);
                        }
                    }
                    if !conflicts.is_empty() {
                        return Err(EngineError::Core(AxiomError::StrictSlotConflict {
                            conflicts: vec![SlotConflict {
                                kind: assertion.kind,
                                target_assertions: conflicts,
                                source_assertions: vec![assertion.aid],
                            }],
                        }));
                    }
                }
            }

            staged_superseded.extend(assertion.supersedes.iter().copied());
            staged.insert(assertion.aid, assertion);
        }

        // Write-Before-Mutate (ADR-011): WAL + fsync must succeed before mutating RAM.
        self.storage.commit_assertions(frame_id, batch)?;

        let mut added_ids = Vec::with_capacity(batch.len());
        for assertion in batch {
            let aid = assertion.aid;
            self.clock
                .observe(assertion.t_assert, assertion.t_assert.physical_ms);
            self.index.insert(assertion, &self.slots);
            self.assertions.insert(aid, assertion.clone());
            self.unsealed_assertions.push(aid);
            added_ids.push(aid);
        }
        if let Some(frame) = self.frames.get_mut(&frame_id) {
            frame.overlay.extend(added_ids);
        }
        if let Some(cache) = self.frame_caches.get_mut(&frame_id) {
            for assertion in batch {
                apply_assertion_to_cache(&self.index, cache, assertion);
            }
        }

        if let Err(seal_err) = self.maybe_auto_seal() {
            // WAL commit already succeeded durably; do not report committed writes as failed.
            let _ = seal_err;
        }
        Ok(())
    }

    /// **Fork (`fork(base)`):** True O(1) copy-on-write bitmap clone — zero DAG traversal!
    pub fn fork(&mut self, base_id: FrameId, new_fid: FrameId) -> Result<FrameId, EngineError> {
        if self.frames.contains_key(&new_fid) {
            return Err(EngineError::Core(AxiomError::DuplicateFrame(new_fid)));
        }
        let base = self
            .frames
            .get(&base_id)
            .ok_or(AxiomError::FrameNotFound(base_id))?;
        let policy = base.policy;
        let valid_at = base.valid_at;
        let cloned_cache = self.frame_caches[&base_id].clone();
        let cut = CausalFrontier::from_tips(cloned_cache.frontier_tips.iter().copied());

        let frame = Frame {
            fid: new_fid,
            base: Some(base_id),
            cut,
            overlay: BTreeSet::new(),
            valid_at,
            policy,
            read_only: false,
        };
        self.storage
            .commit_frame_fork(new_fid, base_id, policy, valid_at, false)?;
        self.frames.insert(new_fid, frame);
        self.frame_caches.insert(new_fid, cloned_cache);
        Ok(new_fid)
    }

    /// Creates a writable ephemeral frame anchored at an explicit causal frontier `cut`
    /// (used by Merkle-DAG anti-entropy replication to stage missing assertions at the exact LCA).
    pub fn fork_at_cut(
        &mut self,
        new_fid: FrameId,
        cut: CausalFrontier,
        policy: PolicyId,
    ) -> Result<FrameId, EngineError> {
        if self.frames.contains_key(&new_fid) {
            return Err(EngineError::Core(AxiomError::DuplicateFrame(new_fid)));
        }
        for aid in cut.iter() {
            if !self.index.causal.contains(*aid) {
                return Err(EngineError::Core(AxiomError::AssertionNotFound(*aid)));
            }
        }
        let frame = Frame {
            fid: new_fid,
            base: None,
            cut,
            overlay: BTreeSet::new(),
            valid_at: None,
            policy,
            read_only: false,
        };
        let cache = build_frame_cache(&self.index, &frame);
        let desc = FrameDescriptor::from_frame(&frame);
        self.storage.commit_frame_create(&desc)?;
        self.frames.insert(new_fid, frame);
        self.frame_caches.insert(new_fid, cache);
        Ok(new_fid)
    }

    /// **Batch Fork (`fork_batch`):** Creates multiple child frames from `base_id`
    /// in one group-committed WAL append and one `sync_file()`.
    pub fn fork_batch(
        &mut self,
        base_id: FrameId,
        new_fids: &[FrameId],
    ) -> Result<Vec<FrameId>, EngineError> {
        if new_fids.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = BTreeSet::new();
        for &fid in new_fids {
            if self.frames.contains_key(&fid) || !seen.insert(fid) {
                return Err(EngineError::Core(AxiomError::DuplicateFrame(fid)));
            }
        }
        let base = self
            .frames
            .get(&base_id)
            .ok_or(AxiomError::FrameNotFound(base_id))?;
        let policy = base.policy;
        let valid_at = base.valid_at;
        let base_cache = self.frame_caches[&base_id].clone();
        let cut = CausalFrontier::from_tips(base_cache.frontier_tips.iter().copied());

        let entries = new_fids
            .iter()
            .map(|&fid| axiom_storage::encode_fork_wal_entry(fid, base_id, policy, valid_at, false))
            .collect();
        self.storage.commit_wal_entries(entries)?;

        for &fid in new_fids {
            self.frames.insert(
                fid,
                Frame {
                    fid,
                    base: Some(base_id),
                    cut: cut.clone(),
                    overlay: BTreeSet::new(),
                    valid_at,
                    policy,
                    read_only: false,
                },
            );
            self.frame_caches.insert(fid, base_cache.clone());
        }
        Ok(new_fids.to_vec())
    }

    /// **Pin (`pin(base, cut, valid_at)`):** Durably records a read-only historical frame.
    pub fn pin(
        &mut self,
        base_id: FrameId,
        pinned_fid: FrameId,
        cut: Option<CausalFrontier>,
        valid_at: Option<i64>,
    ) -> Result<FrameId, EngineError> {
        if self.frames.contains_key(&pinned_fid) {
            return Err(EngineError::Core(AxiomError::DuplicateFrame(pinned_fid)));
        }
        let policy = self
            .frames
            .get(&base_id)
            .ok_or(AxiomError::FrameNotFound(base_id))?
            .policy;
        let (chosen_cut, cache, has_explicit_cut) = match cut {
            Some(c) => {
                for aid in c.iter() {
                    if !self.index.causal.contains(*aid) {
                        return Err(EngineError::Core(AxiomError::AssertionNotFound(*aid)));
                    }
                }
                let dummy = Frame {
                    fid: pinned_fid,
                    base: Some(base_id),
                    cut: c.clone(),
                    overlay: BTreeSet::new(),
                    valid_at,
                    policy,
                    read_only: true,
                };
                let cache = build_frame_cache(&self.index, &dummy);
                (c, cache, true)
            }
            None => {
                let cloned = self.frame_caches[&base_id].clone();
                let c = CausalFrontier::from_tips(cloned.frontier_tips.iter().copied());
                (c, cloned, false)
            }
        };

        let frame = Frame {
            fid: pinned_fid,
            base: Some(base_id),
            cut: chosen_cut,
            overlay: BTreeSet::new(),
            valid_at,
            policy,
            read_only: true,
        };
        if has_explicit_cut {
            let desc = FrameDescriptor::from_frame(&frame);
            self.storage.commit_frame_create(&desc)?;
        } else {
            self.storage
                .commit_frame_fork(pinned_fid, base_id, policy, valid_at, true)?;
        }
        self.frames.insert(pinned_fid, frame);
        self.frame_caches.insert(pinned_fid, cache);
        Ok(pinned_fid)
    }

    /// Seals all accumulated unsealed assertions into a new immutable `.axseg` segment,
    /// atomically updates `.axman` with all current frames, and rotates `.axwal`.
    pub fn seal_segment(&mut self) -> Result<Option<u64>, EngineError> {
        if self.unsealed_assertions.is_empty() {
            return Ok(None);
        }
        let to_seal: Vec<Assertion> = self
            .unsealed_assertions
            .iter()
            .map(|aid| self.assertions[aid].clone())
            .collect();
        let frame_descs: Vec<FrameDescriptor> = self
            .frames
            .values()
            .map(FrameDescriptor::from_frame)
            .collect();
        let seg_id = self.storage.seal_segment(&to_seal, frame_descs)?;
        self.unsealed_assertions.clear();
        Ok(Some(seg_id))
    }

    pub fn current_frontier(&self, frame_id: FrameId) -> Result<CausalFrontier, EngineError> {
        let cache = self
            .frame_caches
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?;
        Ok(CausalFrontier::from_tips(
            cache.frontier_tips.iter().copied(),
        ))
    }

    pub fn reachable_ids(&self, frame_id: FrameId) -> Result<BTreeSet<AssertionId>, EngineError> {
        let cache = self
            .frame_caches
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?;
        Ok(cache
            .closure
            .iter()
            .filter_map(|seq| self.index.causal.aid_of(seq))
            .collect())
    }

    pub fn is_active(&self, frame_id: FrameId, aid: AssertionId) -> Result<bool, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        Ok(self.is_active_in_cache(aid, cache, valid_at))
    }

    pub fn active_assertions(&self, frame_id: FrameId) -> Result<Vec<&Assertion>, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        Ok(cache
            .closure
            .difference_iter(&cache.superseded)
            .filter_map(|seq| {
                let aid = self.index.causal.aid_of(seq)?;
                let a = &self.assertions[&aid];
                if a.op != AssertionOp::Assert {
                    return None;
                }
                if let Some(t) = valid_at
                    && !a.t_valid.contains(t)
                {
                    return None;
                }
                Some(a)
            })
            .collect())
    }

    /// **Overlay (`F_base ⊕ F_top`):** Active assertions when stacking `top_id` over `base_id`.
    pub fn overlay_active(
        &self,
        base_id: FrameId,
        top_id: FrameId,
    ) -> Result<Vec<&Assertion>, EngineError> {
        let stack = FrameStack::new(base_id).push(top_id);
        self.stack_active_assertions(&stack, None)
    }

    /// **Multi-Layer Frame Stack (`L₀ ⊕ L₁ ⊕ ... ⊕ Lₖ`):** Bitmap-accelerated reality
    /// composition where higher layers override lower layers on matching keyed `SlotKey`s,
    /// optionally filtered by a [`VisibilityScope`].
    pub fn stack_active_assertions(
        &self,
        stack: &FrameStack,
        scope: Option<&VisibilityScope>,
    ) -> Result<Vec<&Assertion>, EngineError> {
        let stack_bm = self.prepare_stack_bitmaps(stack)?;
        let (layer_caches, effective_valid, combined, combined_superseded) = (
            stack_bm.layer_caches,
            stack_bm.effective_valid,
            stack_bm.combined,
            stack_bm.combined_superseded,
        );

        let mut candidates = Vec::new();
        let mut active_by_slot: BTreeMap<SlotKey, Vec<(usize, ValidInterval)>> = BTreeMap::new();
        for seq in combined.difference_iter(&combined_superseded) {
            let Some(aid) = self.index.causal.aid_of(seq) else {
                continue;
            };
            let assertion = &self.assertions[&aid];
            if assertion.op != AssertionOp::Assert {
                continue;
            }
            if let Some(t) = effective_valid
                && !assertion.t_valid.contains(t)
            {
                continue;
            }
            if scope.is_some_and(|s| !s.matches(assertion)) {
                continue;
            }
            let intro_layer = introducing_layer(&layer_caches, seq);
            let key = self.slots.slot_key_for(assertion);
            if matches!(key, SlotKey::Keyed { .. }) {
                active_by_slot
                    .entry(key.clone())
                    .or_default()
                    .push((intro_layer, assertion.t_valid));
            }
            candidates.push((assertion, intro_layer, key));
        }

        let mut result = Vec::new();
        for (assertion, intro_layer, key) in candidates {
            if matches!(key, SlotKey::Keyed { .. })
                && active_by_slot.get(&key).is_some_and(|entries| {
                    entries.iter().any(|&(other_layer, other_valid)| {
                        other_layer > intro_layer
                            && intervals_conflict(assertion.t_valid, other_valid, effective_valid)
                    })
                })
            {
                continue;
            }
            result.push(assertion);
        }
        Ok(result)
    }

    /// **Stacked Document Projection:** Indexed entity document projection across a multi-layer
    /// [`FrameStack`] with exact higher-layer slot override semantics.
    pub fn project_stack_document(
        &self,
        stack: &FrameStack,
        entity: Identity,
        scope: Option<&VisibilityScope>,
    ) -> Result<DocumentProjection, EngineError> {
        let stack_bm = self.prepare_stack_bitmaps(stack)?;
        let (layer_caches, effective_valid, combined, combined_superseded) = (
            stack_bm.layer_caches,
            stack_bm.effective_valid,
            stack_bm.combined,
            stack_bm.combined_superseded,
        );
        let subject_role = self.slots.subject_role();

        let mut fields: BTreeMap<(KindId, RoleId), Vec<Atom>> = BTreeMap::new();
        let mut active_assertions = Vec::new();

        if let Some(candidates) = self.index.identity.lookup(entity) {
            for &aid in candidates {
                if !self.is_active_in_stack(
                    aid,
                    &layer_caches,
                    &combined,
                    &combined_superseded,
                    effective_valid,
                    scope,
                ) {
                    continue;
                }
                let assertion = &self.assertions[&aid];
                active_assertions.push(aid);
                for (role, atom) in &assertion.bindings {
                    if *role == subject_role && atom.as_ref_id() == Some(entity) {
                        continue;
                    }
                    fields
                        .entry((assertion.kind, *role))
                        .or_default()
                        .push(atom.clone());
                }
            }
        }

        Ok(DocumentProjection {
            entity,
            frame: stack.top(),
            fields,
            active_assertions,
        })
    }

    /// **Stacked Hypergraph Projection:** Indexed `(role, atom)` probe across a multi-layer
    /// [`FrameStack`] with exact higher-layer slot override semantics.
    pub fn project_stack_hypergraph(
        &self,
        stack: &FrameStack,
        role: RoleId,
        atom: &Atom,
        scope: Option<&VisibilityScope>,
    ) -> Result<Vec<&Assertion>, EngineError> {
        let stack_bm = self.prepare_stack_bitmaps(stack)?;
        let (layer_caches, effective_valid, combined, combined_superseded) = (
            stack_bm.layer_caches,
            stack_bm.effective_valid,
            stack_bm.combined,
            stack_bm.combined_superseded,
        );
        let mut matches = Vec::new();
        if let Some(candidates) = self.index.incidence.lookup_role_atom(role, atom) {
            for &aid in candidates {
                if self.is_active_in_stack(
                    aid,
                    &layer_caches,
                    &combined,
                    &combined_superseded,
                    effective_valid,
                    scope,
                ) {
                    matches.push(&self.assertions[&aid]);
                }
            }
        }
        Ok(matches)
    }

    /// Scoped document projection on a single `Frame`.
    pub fn project_document_scoped(
        &self,
        frame_id: FrameId,
        entity: Identity,
        scope: &VisibilityScope,
    ) -> Result<DocumentProjection, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        let subject_role = self.slots.subject_role();
        let mut fields: BTreeMap<(KindId, RoleId), Vec<Atom>> = BTreeMap::new();
        let mut active_assertions = Vec::new();
        if let Some(candidates) = self.index.identity.lookup(entity) {
            for &aid in candidates {
                if !self.is_active_in_cache(aid, cache, valid_at) {
                    continue;
                }
                let assertion = &self.assertions[&aid];
                if !scope.matches(assertion) {
                    continue;
                }
                active_assertions.push(aid);
                for (role, atom) in &assertion.bindings {
                    if *role == subject_role && atom.as_ref_id() == Some(entity) {
                        continue;
                    }
                    fields
                        .entry((assertion.kind, *role))
                        .or_default()
                        .push(atom.clone());
                }
            }
        }
        Ok(DocumentProjection {
            entity,
            frame: frame_id,
            fields,
            active_assertions,
        })
    }

    /// Scoped hypergraph neighborhood projection on a single `Frame`.
    pub fn project_hypergraph_scoped(
        &self,
        frame_id: FrameId,
        role: RoleId,
        atom: &Atom,
        scope: &VisibilityScope,
    ) -> Result<Vec<&Assertion>, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        let mut matches = Vec::new();
        if let Some(candidates) = self.index.incidence.lookup_role_atom(role, atom) {
            for &aid in candidates {
                if self.is_active_in_cache(aid, cache, valid_at) {
                    let assertion = &self.assertions[&aid];
                    if scope.matches(assertion) {
                        matches.push(assertion);
                    }
                }
            }
        }
        Ok(matches)
    }

    /// Read-only dry-run inspecting what [`Self::merge`] would import and how each
    /// conflicting slot would be resolved without mutating RAM or WAL.
    pub fn inspect_merge_conflicts(
        &self,
        target_id: FrameId,
        source_id: FrameId,
    ) -> Result<MergePreview, EngineError> {
        let target = self
            .frames
            .get(&target_id)
            .ok_or(AxiomError::FrameNotFound(target_id))?;
        if !self.frames.contains_key(&source_id) {
            return Err(EngineError::Core(AxiomError::FrameNotFound(source_id)));
        }
        let target_policy = target.policy;
        let target_valid_at = target.valid_at;

        let target_cache = &self.frame_caches[&target_id];
        let source_cache = &self.frame_caches[&source_id];
        let would_import: Vec<AssertionId> = source_cache
            .closure
            .difference_iter(&target_cache.closure)
            .filter_map(|seq| self.index.causal.aid_of(seq))
            .collect();

        let mut combined_bitmap = target_cache.closure.clone();
        combined_bitmap.union_with(&source_cache.closure);
        let combined_superseded = self
            .index
            .causal
            .superseded_bitmap_for_closure(&combined_bitmap);

        let mut by_slot: BTreeMap<SlotKey, Vec<AssertionId>> = BTreeMap::new();
        for seq in combined_bitmap.difference_iter(&combined_superseded) {
            let Some(aid) = self.index.causal.aid_of(seq) else {
                continue;
            };
            let a = &self.assertions[&aid];
            if a.op != AssertionOp::Assert {
                continue;
            }
            if let Some(t) = target_valid_at
                && !a.t_valid.contains(t)
            {
                continue;
            }
            let key = self.slots.slot_key_for(a);
            if matches!(key, SlotKey::Keyed { .. }) {
                by_slot.entry(key).or_default().push(aid);
            }
        }

        let mut resolutions = Vec::new();
        let mut has_strict_conflicts = false;
        for (slot_key, aids) in by_slot {
            if aids.len() < 2 {
                continue;
            }
            let mut target_diverged = Vec::new();
            let mut source_diverged = Vec::new();
            for aid in aids {
                let Some(seq) = self.index.causal.seq_of(aid) else {
                    continue;
                };
                let in_target = target_cache.closure.contains(seq);
                let in_source = source_cache.closure.contains(seq);
                if in_target && !in_source {
                    target_diverged.push(aid);
                } else if in_source && !in_target {
                    source_diverged.push(aid);
                }
            }
            if target_diverged.is_empty() || source_diverged.is_empty() {
                continue;
            }
            let components = overlap_components(
                &target_diverged,
                &source_diverged,
                &self.assertions,
                target_valid_at,
            );
            let kind = slot_key.kind();
            let policy = self.policies.resolve(target_policy, kind);
            for (comp_target, comp_source) in components {
                let conflict = SlotConflict {
                    kind,
                    target_assertions: comp_target.clone(),
                    source_assertions: comp_source.clone(),
                };
                match policy {
                    ResolutionPolicy::Strict => {
                        has_strict_conflicts = true;
                        resolutions.push(PlannedResolution::StrictConflict(conflict));
                    }
                    ResolutionPolicy::Coexist => {
                        resolutions.push(PlannedResolution::Coexist(conflict));
                    }
                    ResolutionPolicy::LastWriteWins => {
                        let winner = comp_target
                            .iter()
                            .chain(comp_source.iter())
                            .copied()
                            .max_by_key(|id| (self.assertions[id].t_assert, *id))
                            .expect("non-empty conflict set");
                        resolutions.push(PlannedResolution::LastWriteWins { conflict, winner });
                    }
                    ResolutionPolicy::Lattice(op) => {
                        resolutions.push(PlannedResolution::Lattice { conflict, op });
                    }
                }
            }
        }

        Ok(MergePreview {
            target: target_id,
            source: source_id,
            would_import,
            resolutions,
            has_strict_conflicts,
        })
    }

    /// Atomically rebases `branch_id \ onto_id` onto `onto_id`, creating a new frame
    /// `rebased_fid`. Validates every rewritten assertion against a staged cache *before*
    /// committing `[FrameFork, BatchCommit]` in a single WAL sync — zero side effects on conflict.
    pub fn rebase(
        &mut self,
        branch_id: FrameId,
        onto_id: FrameId,
        rebased_fid: FrameId,
        actor: Identity,
    ) -> Result<RebaseReport, EngineError> {
        if self.frames.contains_key(&rebased_fid) {
            return Err(EngineError::Core(AxiomError::DuplicateFrame(rebased_fid)));
        }
        let branch_cache = self
            .frame_caches
            .get(&branch_id)
            .ok_or(AxiomError::FrameNotFound(branch_id))?;
        let onto_frame = self
            .frames
            .get(&onto_id)
            .ok_or(AxiomError::FrameNotFound(onto_id))?;
        let onto_policy = onto_frame.policy;
        let onto_valid_at = onto_frame.valid_at;
        let onto_cache = self.frame_caches[&onto_id].clone();

        let mut branch_only: Vec<AssertionId> = branch_cache
            .closure
            .difference_iter(&onto_cache.closure)
            .filter_map(|seq| self.index.causal.aid_of(seq))
            .collect();
        branch_only.sort_by_key(|id| (self.assertions[id].t_assert, *id));

        let mut rewritten_map: BTreeMap<AssertionId, AssertionId> = BTreeMap::new();
        for &old_aid in &branch_only {
            rewritten_map.insert(
                old_aid,
                AssertionId::from_label(&format!("axiom:rebase:{rebased_fid}:{old_aid}")),
            );
        }

        let mut temp_clock = self.clock.clone();
        let mut staged_superseded: BTreeSet<AssertionId> = BTreeSet::new();
        let mut staged_map: BTreeMap<AssertionId, Assertion> = BTreeMap::new();
        let mut rewritten_vec: Vec<Assertion> = Vec::with_capacity(branch_only.len());

        for old_aid in branch_only {
            let old = &self.assertions[&old_aid];
            let new_aid = rewritten_map[&old_aid];
            if self.assertions.contains_key(&new_aid) || staged_map.contains_key(&new_aid) {
                return Err(EngineError::Core(AxiomError::DuplicateAssertion(new_aid)));
            }

            let mut new_supersedes = BTreeSet::new();
            for &s in &old.supersedes {
                if let Some(&mapped) = rewritten_map.get(&s) {
                    new_supersedes.insert(mapped);
                } else if self
                    .index
                    .causal
                    .seq_of(s)
                    .is_some_and(|seq| onto_cache.closure.contains(seq))
                {
                    new_supersedes.insert(s);
                }
            }
            let mut new_causes = BTreeSet::new();
            for &c in &old.causes {
                if let Some(&mapped) = rewritten_map.get(&c) {
                    new_causes.insert(mapped);
                } else if self
                    .index
                    .causal
                    .seq_of(c)
                    .is_some_and(|seq| onto_cache.closure.contains(seq))
                {
                    new_causes.insert(c);
                }
            }

            let mut ts = temp_clock.tick(temp_clock.current().physical_ms);
            for parent_id in new_supersedes.iter().chain(new_causes.iter()) {
                let parent_ts = staged_map
                    .get(parent_id)
                    .map(|a| a.t_assert)
                    .or_else(|| self.index.causal.timestamp_of(*parent_id))
                    .ok_or(AxiomError::AssertionNotFound(*parent_id))?;
                if ts <= parent_ts {
                    ts = temp_clock.observe(parent_ts, ts.physical_ms);
                }
            }

            let candidate = Assertion {
                aid: new_aid,
                kind: old.kind,
                op: old.op,
                bindings: old.bindings.clone(),
                supersedes: new_supersedes,
                causes: new_causes,
                t_valid: old.t_valid,
                t_assert: ts,
                provenance: actor,
            };
            candidate.validate_local()?;

            if candidate.op == AssertionOp::Assert
                && self.policies.resolve(onto_policy, candidate.kind) == ResolutionPolicy::Strict
            {
                let key = self.slots.slot_key_for(&candidate);
                if matches!(key, SlotKey::Keyed { .. }) {
                    let mut conflicts = Vec::new();
                    if let Some(cands) = self.index.slot.candidates_for(&key) {
                        for &cand_id in cands {
                            if candidate.supersedes.contains(&cand_id)
                                || staged_superseded.contains(&cand_id)
                            {
                                continue;
                            }
                            let Some(seq) = self.index.causal.seq_of(cand_id) else {
                                continue;
                            };
                            if !onto_cache.closure.contains(seq)
                                || onto_cache.superseded.contains(seq)
                            {
                                continue;
                            }
                            let existing = &self.assertions[&cand_id];
                            if existing.op != AssertionOp::Assert {
                                continue;
                            }
                            if let Some(t) = onto_valid_at
                                && !existing.t_valid.contains(t)
                            {
                                continue;
                            }
                            if intervals_conflict(
                                existing.t_valid,
                                candidate.t_valid,
                                onto_valid_at,
                            ) {
                                conflicts.push(cand_id);
                            }
                        }
                    }
                    for (&cand_id, cand) in &staged_map {
                        if candidate.supersedes.contains(&cand_id)
                            || staged_superseded.contains(&cand_id)
                            || cand.op != AssertionOp::Assert
                        {
                            continue;
                        }
                        if self.slots.slot_key_for(cand) == key
                            && intervals_conflict(cand.t_valid, candidate.t_valid, onto_valid_at)
                        {
                            conflicts.push(cand_id);
                        }
                    }
                    if !conflicts.is_empty() {
                        return Err(EngineError::Core(AxiomError::StrictSlotConflict {
                            conflicts: vec![SlotConflict {
                                kind: candidate.kind,
                                target_assertions: conflicts,
                                source_assertions: vec![candidate.aid],
                            }],
                        }));
                    }
                }
            }

            staged_superseded.extend(candidate.supersedes.iter().copied());
            staged_map.insert(new_aid, candidate.clone());
            rewritten_vec.push(candidate);
        }

        // Write-Before-Mutate: commit fork + rebased batch atomically in a single WAL sync.
        let mut entries = Vec::with_capacity(2);
        entries.push(axiom_storage::encode_fork_wal_entry(
            rebased_fid,
            onto_id,
            onto_policy,
            onto_valid_at,
            false,
        ));
        if !rewritten_vec.is_empty() {
            entries.push(axiom_storage::encode_batch_wal_entry(
                rebased_fid,
                &rewritten_vec,
            )?);
        }
        self.storage.commit_wal_entries(entries)?;

        self.clock = temp_clock;
        let cut = CausalFrontier::from_tips(onto_cache.frontier_tips.iter().copied());
        let mut overlay = BTreeSet::new();
        let mut new_cache = onto_cache;
        for assertion in &rewritten_vec {
            self.index.insert(assertion, &self.slots);
            self.assertions.insert(assertion.aid, assertion.clone());
            self.unsealed_assertions.push(assertion.aid);
            overlay.insert(assertion.aid);
            apply_assertion_to_cache(&self.index, &mut new_cache, assertion);
        }
        self.frames.insert(
            rebased_fid,
            Frame {
                fid: rebased_fid,
                base: Some(onto_id),
                cut,
                overlay,
                valid_at: onto_valid_at,
                policy: onto_policy,
                read_only: false,
            },
        );
        self.frame_caches.insert(rebased_fid, new_cache);
        if let Err(seal_err) = self.maybe_auto_seal() {
            let _ = seal_err;
        }

        Ok(RebaseReport {
            branch: branch_id,
            onto: onto_id,
            rebased_frame: rebased_fid,
            replayed_count: rewritten_vec.len(),
            rewritten_map,
        })
    }

    /// Transplants `source_aids` into `target_id` atomically while preserving causal closure
    /// (Axiom 3), strict conflict detection (Axiom 8), and monotonic HLCs (Axiom 6).
    pub fn cherry_pick(
        &mut self,
        target_id: FrameId,
        source_aids: &[AssertionId],
        actor: Identity,
    ) -> Result<CherryPickReport, EngineError> {
        let (target_valid_at, target_cache) = {
            let target = self
                .frames
                .get(&target_id)
                .ok_or(AxiomError::FrameNotFound(target_id))?;
            if target.read_only {
                return Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(
                    target_id,
                )));
            }
            (target.valid_at, self.frame_caches[&target_id].clone())
        };

        let mut ordered: Vec<AssertionId> = Vec::with_capacity(source_aids.len());
        let mut seen = BTreeSet::new();
        for &aid in source_aids {
            if !self.assertions.contains_key(&aid) {
                return Err(EngineError::Core(AxiomError::AssertionNotFound(aid)));
            }
            if seen.insert(aid) {
                ordered.push(aid);
            }
        }
        ordered.sort_by_key(|id| (self.assertions[id].t_assert, *id));

        let mut picked_map: BTreeMap<AssertionId, AssertionId> = BTreeMap::new();
        for &old_aid in &ordered {
            picked_map.insert(
                old_aid,
                AssertionId::from_label(&format!("axiom:cherry:{target_id}:{old_aid}")),
            );
        }

        let mut temp_clock = self.clock.clone();
        let mut staged_map: BTreeMap<AssertionId, Assertion> = BTreeMap::new();
        let mut rewritten = Vec::with_capacity(ordered.len());

        for old_aid in ordered {
            let old = &self.assertions[&old_aid];
            let new_aid = picked_map[&old_aid];

            let mut new_causes = BTreeSet::new();
            for &c in &old.causes {
                if let Some(&mapped) = picked_map.get(&c) {
                    new_causes.insert(mapped);
                } else if self
                    .index
                    .causal
                    .seq_of(c)
                    .is_some_and(|seq| target_cache.closure.contains(seq))
                {
                    new_causes.insert(c);
                }
            }

            let mut new_supersedes = BTreeSet::new();
            for &s in &old.supersedes {
                if let Some(&mapped) = picked_map.get(&s) {
                    new_supersedes.insert(mapped);
                } else if self
                    .index
                    .causal
                    .seq_of(s)
                    .is_some_and(|seq| target_cache.closure.contains(seq))
                {
                    new_supersedes.insert(s);
                }
            }
            // If cherry-picking an update (non-empty original supersedes), supersede any
            // currently active claim on the same keyed slot in `target_id`.
            if !old.supersedes.is_empty() {
                let key = self.slots.slot_key_for(old);
                if matches!(key, SlotKey::Keyed { .. })
                    && let Some(cands) = self.index.slot.candidates_for(&key)
                {
                    for &cand_id in cands {
                        if let Some(cand) = self.assertions.get(&cand_id)
                            && self.is_active_in_cache(cand_id, &target_cache, target_valid_at)
                            && intervals_conflict(cand.t_valid, old.t_valid, target_valid_at)
                        {
                            new_supersedes.insert(cand_id);
                        }
                    }
                }
            }

            let mut ts = temp_clock.tick(temp_clock.current().physical_ms);
            for parent_id in new_supersedes.iter().chain(new_causes.iter()) {
                let parent_ts = staged_map
                    .get(parent_id)
                    .map(|a| a.t_assert)
                    .or_else(|| self.index.causal.timestamp_of(*parent_id))
                    .ok_or(AxiomError::AssertionNotFound(*parent_id))?;
                if ts <= parent_ts {
                    ts = temp_clock.observe(parent_ts, ts.physical_ms);
                }
            }

            let candidate = Assertion {
                aid: new_aid,
                kind: old.kind,
                op: old.op,
                bindings: old.bindings.clone(),
                supersedes: new_supersedes,
                causes: new_causes,
                t_valid: old.t_valid,
                t_assert: ts,
                provenance: actor,
            };
            staged_map.insert(new_aid, candidate.clone());
            rewritten.push(candidate);
        }

        self.append_batch(target_id, &rewritten)?;
        Ok(CherryPickReport {
            target: target_id,
            picked_map,
        })
    }

    /// **Diff (`diff(left, right)`):** Bitwise chunked diff skipping shared `Arc` chunks in O(1)!
    pub fn diff(&self, left_id: FrameId, right_id: FrameId) -> Result<FrameDiff, EngineError> {
        let left_cache = self
            .frame_caches
            .get(&left_id)
            .ok_or(AxiomError::FrameNotFound(left_id))?;
        let right_cache = self
            .frame_caches
            .get(&right_id)
            .ok_or(AxiomError::FrameNotFound(right_id))?;

        let mut added = Vec::new();
        let mut retracted = Vec::new();
        let mut superseded_set = BTreeSet::new();

        for seq in right_cache.closure.difference_iter(&left_cache.closure) {
            let aid = self.index.causal.aid_of(seq).expect("valid seq");
            let assertion = &self.assertions[&aid];
            match assertion.op {
                AssertionOp::Assert => added.push(aid),
                AssertionOp::Retract => retracted.push(aid),
            }
            for &target in &assertion.supersedes {
                if self
                    .index
                    .causal
                    .seq_of(target)
                    .is_some_and(|ts| left_cache.closure.contains(ts))
                {
                    superseded_set.insert(target);
                }
            }
        }

        let removed_from_right_view = left_cache
            .closure
            .difference_iter(&right_cache.closure)
            .filter_map(|seq| {
                let aid = self.index.causal.aid_of(seq)?;
                (self.assertions[&aid].op == AssertionOp::Assert).then_some(aid)
            })
            .collect();

        Ok(FrameDiff {
            left: left_id,
            right: right_id,
            added,
            retracted,
            superseded: superseded_set.into_iter().collect(),
            removed_from_right_view,
        })
    }

    /// **Merge (`merge(target, source)`):** Atomic three-way causal merge persisted
    /// as a single `WalRecordKind::FrameMerge` record before mutating RAM.
    pub fn merge(
        &mut self,
        target_id: FrameId,
        source_id: FrameId,
        merger_provenance: Identity,
    ) -> Result<MergeReport, EngineError> {
        let (target_policy, target_valid_at) = {
            let target = self
                .frames
                .get(&target_id)
                .ok_or(AxiomError::FrameNotFound(target_id))?;
            if target.read_only {
                return Err(EngineError::Core(AxiomError::ReadOnlyPinnedFrame(
                    target_id,
                )));
            }
            (target.policy, target.valid_at)
        };
        if !self.frames.contains_key(&source_id) {
            return Err(EngineError::Core(AxiomError::FrameNotFound(source_id)));
        }

        let target_cache = &self.frame_caches[&target_id];
        let source_cache = &self.frame_caches[&source_id];
        let imported: Vec<AssertionId> = source_cache
            .closure
            .difference_iter(&target_cache.closure)
            .filter_map(|seq| self.index.causal.aid_of(seq))
            .collect();
        let target_set: BTreeSet<AssertionId> = target_cache
            .closure
            .iter()
            .filter_map(|seq| self.index.causal.aid_of(seq))
            .collect();
        let source_set: BTreeSet<AssertionId> = source_cache
            .closure
            .iter()
            .filter_map(|seq| self.index.causal.aid_of(seq))
            .collect();
        let lca_set: BTreeSet<AssertionId> = target_cache
            .closure
            .intersection_iter(&source_cache.closure)
            .filter_map(|seq| self.index.causal.aid_of(seq))
            .collect();
        let mut combined_bitmap = target_cache.closure.clone();
        combined_bitmap.union_with(&source_cache.closure);
        let combined_superseded = self
            .index
            .causal
            .superseded_bitmap_for_closure(&combined_bitmap);

        let mut by_slot: BTreeMap<SlotKey, Vec<AssertionId>> = BTreeMap::new();
        for seq in combined_bitmap.difference_iter(&combined_superseded) {
            let Some(aid) = self.index.causal.aid_of(seq) else {
                continue;
            };
            let a = &self.assertions[&aid];
            if a.op != AssertionOp::Assert {
                continue;
            }
            if let Some(t) = target_valid_at
                && !a.t_valid.contains(t)
            {
                continue;
            }
            let key = self.slots.slot_key_for(a);
            if matches!(key, SlotKey::Keyed { .. }) {
                by_slot.entry(key).or_default().push(aid);
            }
        }

        let mut strict_conflicts = Vec::new();
        let mut coexisting_conflicts = Vec::new();
        let mut pending_resolutions: Vec<Assertion> = Vec::new();

        for (slot_key, aids) in by_slot {
            if aids.len() < 2 {
                continue;
            }
            let target_diverged: Vec<AssertionId> = aids
                .iter()
                .copied()
                .filter(|id| target_set.contains(id) && !lca_set.contains(id))
                .collect();
            let source_diverged: Vec<AssertionId> = aids
                .iter()
                .copied()
                .filter(|id| source_set.contains(id) && !lca_set.contains(id))
                .collect();
            if target_diverged.is_empty() || source_diverged.is_empty() {
                continue;
            }
            let components = overlap_components(
                &target_diverged,
                &source_diverged,
                &self.assertions,
                target_valid_at,
            );
            let kind = slot_key.kind();
            let policy = self.policies.resolve(target_policy, kind);
            for (comp_target, comp_source) in components {
                let conflict = SlotConflict {
                    kind,
                    target_assertions: comp_target.clone(),
                    source_assertions: comp_source.clone(),
                };

                match policy {
                    ResolutionPolicy::Strict => strict_conflicts.push(conflict),
                    ResolutionPolicy::Coexist => coexisting_conflicts.push(conflict),
                    ResolutionPolicy::LastWriteWins => {
                        let all_ids: Vec<AssertionId> = comp_target
                            .iter()
                            .chain(comp_source.iter())
                            .copied()
                            .collect();
                        let winner_id = all_ids
                            .iter()
                            .copied()
                            .max_by_key(|id| (self.assertions[id].t_assert, *id))
                            .expect("non-empty conflict set");
                        let winner = &self.assertions[&winner_id];
                        let w_kind = winner.kind;
                        let w_bindings = winner.bindings.clone();
                        let w_valid = winner.t_valid;
                        let res_hlc = self.next_hlc_after(&all_ids)?;
                        let res_aid =
                            AssertionId::for_merge_resolution(target_id, w_kind, &all_ids);
                        let res = Assertion {
                            aid: res_aid,
                            kind: w_kind,
                            op: AssertionOp::Assert,
                            bindings: w_bindings,
                            supersedes: all_ids.iter().copied().collect(),
                            causes: all_ids.into_iter().collect(),
                            t_valid: w_valid,
                            t_assert: res_hlc,
                            provenance: merger_provenance,
                        };
                        res.validate_local()?;
                        pending_resolutions.push(res);
                    }
                    ResolutionPolicy::Lattice(op) => {
                        let all_ids: Vec<AssertionId> = comp_target
                            .iter()
                            .chain(comp_source.iter())
                            .copied()
                            .collect();
                        match self.compute_lattice_resolution(
                            target_id,
                            &slot_key,
                            &all_ids,
                            op,
                            merger_provenance,
                        )? {
                            Some(res) => {
                                res.validate_local()?;
                                pending_resolutions.push(res);
                            }
                            None => coexisting_conflicts.push(conflict),
                        }
                    }
                }
            }
        }

        if !strict_conflicts.is_empty() {
            return Err(EngineError::Core(AxiomError::StrictSlotConflict {
                conflicts: strict_conflicts,
            }));
        }

        // Write-Before-Mutate: commit atomic FrameMerge WAL record before changing RAM.
        self.storage
            .commit_frame_merge(target_id, &imported, &pending_resolutions)?;

        let mut resolution_assertions = Vec::with_capacity(pending_resolutions.len());
        for res in pending_resolutions {
            let aid = res.aid;
            self.index.insert(&res, &self.slots);
            self.assertions.insert(aid, res);
            self.unsealed_assertions.push(aid);
            resolution_assertions.push(aid);
        }

        if let Some(target) = self.frames.get_mut(&target_id) {
            target.overlay.extend(imported.iter().copied());
            target.overlay.extend(resolution_assertions.iter().copied());
            let rebuilt = build_frame_cache(&self.index, target);
            self.frame_caches.insert(target_id, rebuilt);
        }

        if let Err(seal_err) = self.maybe_auto_seal() {
            let _ = seal_err;
        }

        Ok(MergeReport {
            target: target_id,
            source: source_id,
            imported_assertions: imported,
            resolution_assertions,
            coexisting_conflicts,
        })
    }

    /// **Document Projection — O(1) bitmap visibility check per candidate!**
    pub fn project_document(
        &self,
        frame_id: FrameId,
        entity: Identity,
    ) -> Result<DocumentProjection, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        let subject_role = self.slots.subject_role();

        let mut fields: BTreeMap<(KindId, RoleId), Vec<Atom>> = BTreeMap::new();
        let mut active_assertions = Vec::new();

        if let Some(candidates) = self.index.identity.lookup(entity) {
            for &aid in candidates {
                if !self.is_active_in_cache(aid, cache, valid_at) {
                    continue;
                }
                let assertion = &self.assertions[&aid];
                active_assertions.push(aid);
                for (role, atom) in &assertion.bindings {
                    if *role == subject_role && atom.as_ref_id() == Some(entity) {
                        continue;
                    }
                    fields
                        .entry((assertion.kind, *role))
                        .or_default()
                        .push(atom.clone());
                }
            }
        }

        Ok(DocumentProjection {
            entity,
            frame: frame_id,
            fields,
            active_assertions,
        })
    }

    pub fn storage(&self) -> &StorageManager<V> {
        &self.storage
    }

    /// Stores `data` as inline `Literal::Bytes` when `<= 4 KiB` or as an external
    /// chunked `.axblob` object referenced by `Literal::BlobRef` otherwise.
    pub fn put_blob(&self, data: &[u8]) -> Result<Atom, EngineError> {
        if data.len() <= DEFAULT_INLINE_BLOB_THRESHOLD {
            Ok(Atom::bytes(data.to_vec()))
        } else {
            self.put_blob_forced(data, DEFAULT_BLOB_CHUNK_SIZE)
        }
    }

    /// Always stores `data` in the `.axblob` content-addressed store using `chunk_size`,
    /// returning its `Literal::BlobRef` [`Atom`].
    pub fn put_blob_forced(&self, data: &[u8], chunk_size: u32) -> Result<Atom, EngineError> {
        let meta = self.storage.blob_store().put(data, chunk_size)?;
        Ok(Atom::blob_ref(meta.sha256, meta.byte_len, meta.chunk_size))
    }

    /// Retrieves raw bytes for either an inline `Literal::Bytes` or an external `Literal::BlobRef`.
    pub fn get_blob(&self, atom: &Atom) -> Result<Vec<u8>, EngineError> {
        match atom {
            Atom::Lit(Literal::Bytes(bytes)) => Ok(bytes.clone()),
            Atom::Lit(Literal::BlobRef {
                sha256, byte_len, ..
            }) => {
                let bytes = self.storage.blob_store().get(sha256)?;
                if bytes.len() as u64 != *byte_len {
                    return Err(EngineError::Storage(StorageError::CorruptBlob {
                        sha256: axiom_codec::hex_encode(sha256),
                        reason: format!(
                            "BlobRef byte_len {byte_len} disagrees with stored length {}",
                            bytes.len()
                        ),
                    }));
                }
                Ok(bytes)
            }
            _ => Err(EngineError::Storage(StorageError::CorruptBlob {
                sha256: String::new(),
                reason: "atom is not Literal::Bytes or Literal::BlobRef".to_owned(),
            })),
        }
    }

    /// Inserts `value` into the causal RGA sequence `seq_id` immediately after `after`
    /// (`None` inserts at the head). Concurrent inserts after the same predecessor
    /// converge deterministically in descending `(t_assert, aid)` order.
    pub fn seq_insert_after(
        &mut self,
        frame: FrameId,
        seq_id: Identity,
        after: Option<AssertionId>,
        value: Atom,
        actor: Identity,
    ) -> Result<AssertionId, EngineError> {
        let mut ts = self.clock.tick(self.clock.current().physical_ms);
        if let Some(after_id) = after
            && let Some(parent) = self.assertions.get(&after_id)
            && ts <= parent.t_assert
        {
            ts = self.clock.tick(parent.t_assert.physical_ms);
            if ts <= parent.t_assert {
                ts = HlcTimestamp::new(
                    parent.t_assert.physical_ms,
                    parent.t_assert.logical.saturating_add(1),
                    self.clock.current().node_id,
                );
            }
        }
        let aid = derive_seq_assertion_id(b"axiom:seq:ins:v6", frame, seq_id, ts, actor, after);
        let after_atom = match after {
            Some(id) => Atom::reference(id.as_identity()),
            None => Atom::Lit(Literal::Null),
        };
        let mut builder = Assertion::builder(aid, kind_seq_elem(), AssertionOp::Assert, ts, actor)
            .bind(role_seq_id(), Atom::reference(seq_id))
            .bind(role_seq_after(), after_atom)
            .bind(role_seq_value(), value);
        if let Some(after_id) = after {
            builder = builder.cause(after_id);
        }
        let assertion = builder.build()?;
        self.append(frame, assertion)?;
        Ok(aid)
    }

    /// Inserts `value` at the head of sequence `seq_id`.
    pub fn seq_push_front(
        &mut self,
        frame: FrameId,
        seq_id: Identity,
        value: Atom,
        actor: Identity,
    ) -> Result<AssertionId, EngineError> {
        self.seq_insert_after(frame, seq_id, None, value, actor)
    }

    /// Appends `value` after the current tail element of sequence `seq_id`.
    pub fn seq_push_back(
        &mut self,
        frame: FrameId,
        seq_id: Identity,
        value: Atom,
        actor: Identity,
    ) -> Result<AssertionId, EngineError> {
        let tail = self
            .project_sequence(frame, seq_id)?
            .pop()
            .map(|e| e.elem_id);
        self.seq_insert_after(frame, seq_id, tail, value, actor)
    }

    /// Tombstones `elem_id` via an `AssertionOp::Retract` assertion superseding it,
    /// preserving any descendants anchored after `elem_id`.
    pub fn seq_delete(
        &mut self,
        frame: FrameId,
        elem_id: AssertionId,
        actor: Identity,
    ) -> Result<AssertionId, EngineError> {
        let elem = self
            .assertions
            .get(&elem_id)
            .ok_or(AxiomError::AssertionNotFound(elem_id))?;
        let seq_atom = elem
            .bindings
            .get(&role_seq_id())
            .cloned()
            .unwrap_or(Atom::Lit(Literal::Null));
        let seq_id = seq_atom.as_ref_id().unwrap_or_default();
        let parent_ts = elem.t_assert;
        let mut ts = self.clock.tick(self.clock.current().physical_ms);
        if ts <= parent_ts {
            ts = HlcTimestamp::new(
                parent_ts.physical_ms,
                parent_ts.logical.saturating_add(1),
                self.clock.current().node_id,
            );
        }
        let aid =
            derive_seq_assertion_id(b"axiom:seq:del:v6", frame, seq_id, ts, actor, Some(elem_id));
        let retract = Assertion::builder(aid, kind_seq_elem(), AssertionOp::Retract, ts, actor)
            .bind(role_seq_id(), seq_atom)
            .supersede(elem_id)
            .build()?;
        self.append(frame, retract)?;
        Ok(aid)
    }

    /// Deterministically projects the active elements of causal RGA sequence `seq_id`
    /// inside `frame` (preserving tombstones internally so descendants stay anchored).
    pub fn project_sequence(
        &self,
        frame: FrameId,
        seq_id: Identity,
    ) -> Result<Vec<SequenceElem>, EngineError> {
        let valid_at = self
            .frames
            .get(&frame)
            .ok_or(AxiomError::FrameNotFound(frame))?
            .valid_at;
        let cache = &self.frame_caches[&frame];
        let k_elem = kind_seq_elem();
        let seq_atom = Atom::reference(seq_id);
        let mut all_elems = Vec::new();
        let mut active_ids = HashSet::new();

        if let Some(candidates) = self
            .index
            .incidence
            .lookup_role_atom(role_seq_id(), &seq_atom)
        {
            for &aid in candidates {
                let Some(seq) = self.index.causal.seq_of(aid) else {
                    continue;
                };
                if !cache.closure.contains(seq) {
                    continue;
                }
                let a = &self.assertions[&aid];
                if a.kind != k_elem || a.op != AssertionOp::Assert {
                    continue;
                }
                all_elems.push(a);
                if !cache.superseded.contains(seq) && valid_at.is_none_or(|t| a.t_valid.contains(t))
                {
                    active_ids.insert(aid);
                }
            }
        }

        Ok(materialize_rga(&all_elems, &active_ids))
    }

    /// **Frame-Aware Metric/Vector ANN Projection:** Returns up to `k` nearest-neighbor
    /// `VecF32` embeddings visible inside `frame_id` (respecting branch isolation,
    /// supersessions, and bitemporal `valid_at` cuts).
    pub fn project_nearest(
        &self,
        frame_id: FrameId,
        kind: KindId,
        role: RoleId,
        query: &[f32],
        k: usize,
        metric: DistanceMetric,
    ) -> Result<Vec<NearestMatch>, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        let matches = self
            .index
            .vector
            .search_filtered(kind, role, query, k, metric, |aid| {
                self.is_active_in_cache(aid, cache, valid_at)
            });
        Ok(matches
            .into_iter()
            .map(|(aid, entity, score)| NearestMatch { aid, entity, score })
            .collect())
    }

    /// Searches across all `(kind, role)` vector buckets whose dimension matches `query.len()`,
    /// filtered by frame visibility (active, non-superseded, matching `valid_at`).
    pub fn project_nearest_any(
        &self,
        frame_id: FrameId,
        query: &[f32],
        k: usize,
        metric: DistanceMetric,
    ) -> Result<Vec<NearestMatch>, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        let matches = self
            .index
            .vector
            .search_all_filtered(query, k, metric, |aid| {
                self.is_active_in_cache(aid, cache, valid_at)
            });
        Ok(matches
            .into_iter()
            .map(|(aid, entity, score)| NearestMatch { aid, entity, score })
            .collect())
    }

    /// **Hypergraph Neighborhood Projection — O(1) bitmap visibility check!**
    pub fn project_hypergraph(
        &self,
        frame_id: FrameId,
        role: RoleId,
        atom: &Atom,
    ) -> Result<Vec<&Assertion>, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        let mut matches = Vec::new();
        if let Some(candidates) = self.index.incidence.lookup_role_atom(role, atom) {
            for &aid in candidates {
                if self.is_active_in_cache(aid, cache, valid_at) {
                    matches.push(&self.assertions[&aid]);
                }
            }
        }
        Ok(matches)
    }

    /// **Kind-Scoped Hypergraph Probe — O(1) bitmap visibility check!**
    pub fn project_by_kind_role(
        &self,
        frame_id: FrameId,
        kind: KindId,
        role: RoleId,
        atom: &Atom,
    ) -> Result<Vec<&Assertion>, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        let mut matches = Vec::new();
        if let Some(candidates) = self.index.incidence.lookup_kind_role_atom(kind, role, atom) {
            for &aid in candidates {
                if self.is_active_in_cache(aid, cache, valid_at) {
                    matches.push(&self.assertions[&aid]);
                }
            }
        }
        Ok(matches)
    }

    /// **Timeline Projection — O(1) bitmap visibility check!**
    pub fn project_timeline(
        &self,
        frame_id: FrameId,
        entity: Identity,
    ) -> Result<Vec<TimelineEntry>, EngineError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let cache = &self.frame_caches[&frame_id];
        let mut entries = Vec::new();

        if let Some(candidates) = self.index.identity.lookup(entity) {
            for &aid in candidates {
                let Some(seq) = self.index.causal.seq_of(aid) else {
                    continue;
                };
                if !cache.closure.contains(seq) {
                    continue;
                }
                entries.push(TimelineEntry {
                    assertion: self.assertions[&aid].clone(),
                    active_in_frame: self.is_active_in_cache(aid, cache, valid_at),
                });
            }
        }
        entries.sort_by_key(|e| (e.assertion.t_assert, e.assertion.aid));
        Ok(entries)
    }

    /// **Backward Causal Lineage (`causes` DAG only).**
    pub fn trace_lineage(
        &self,
        frame_id: FrameId,
        aid: AssertionId,
    ) -> Result<Vec<&Assertion>, EngineError> {
        let closure = self.reachable_ids(frame_id)?;
        if !closure.contains(&aid) {
            return Err(EngineError::Core(AxiomError::AssertionNotFound(aid)));
        }
        Ok(self
            .index
            .causal
            .trace_causes(aid, &closure)
            .into_iter()
            .map(|id| &self.assertions[&id])
            .collect())
    }

    /// **Forward Causal Impact (`caused_by` DAG only).**
    pub fn trace_impact(
        &self,
        frame_id: FrameId,
        aid: AssertionId,
    ) -> Result<Vec<&Assertion>, EngineError> {
        let closure = self.reachable_ids(frame_id)?;
        if !closure.contains(&aid) {
            return Err(EngineError::Core(AxiomError::AssertionNotFound(aid)));
        }
        Ok(self
            .index
            .causal
            .trace_effects(aid, &closure)
            .into_iter()
            .map(|id| &self.assertions[&id])
            .collect())
    }

    /// Audits the full live engine state against Axioms 1, 2, 3, 6, 7, and 8.
    pub fn verify_all_axioms(&self) -> Result<(), Vec<AxiomError>> {
        let mut errors = Vec::new();

        for assertion in self.assertions.values() {
            if let Err(err) = assertion.validate_local() {
                errors.push(err);
            }
            for parent_id in assertion.supersedes.iter().chain(assertion.causes.iter()) {
                match self.assertions.get(parent_id) {
                    None => errors.push(AxiomError::AssertionNotFound(*parent_id)),
                    Some(parent) => {
                        if assertion.t_assert <= parent.t_assert {
                            errors.push(AxiomError::NonMonotonicAssertionTime {
                                assertion: assertion.aid,
                                child_time: assertion.t_assert,
                                parent: *parent_id,
                                parent_time: parent.t_assert,
                            });
                        }
                    }
                }
            }
        }

        // Explicit 3-color DFS cycle checks for both graphs independently (Axiom 2).
        self.check_graph_acyclic(true, &mut errors);
        self.check_graph_acyclic(false, &mut errors);

        for frame in self.frames.values() {
            let closure = self
                .index
                .causal
                .closure_from(frame.cut.iter().chain(frame.overlay.iter()).copied());
            for &aid in &closure {
                let a = &self.assertions[&aid];
                for &dep in a.supersedes.iter().chain(a.causes.iter()) {
                    if !closure.contains(&dep) {
                        errors.push(AxiomError::DanglingSupersession {
                            assertion: aid,
                            missing: dep,
                        });
                    }
                }
            }

            let mut by_slot: BTreeMap<SlotKey, Vec<AssertionId>> = BTreeMap::new();
            for aid in self.active_ids_in_closure(&closure, frame.valid_at) {
                let a = &self.assertions[&aid];
                if self.policies.resolve(frame.policy, a.kind) != ResolutionPolicy::Strict {
                    continue;
                }
                let key = self.slots.slot_key_for(a);
                if matches!(key, SlotKey::Keyed { .. }) {
                    by_slot.entry(key).or_default().push(aid);
                }
            }
            for (slot_key, aids) in by_slot {
                if aids.len() > 1 {
                    let mut overlaps = false;
                    for i in 0..aids.len() {
                        for j in (i + 1)..aids.len() {
                            if intervals_conflict(
                                self.assertions[&aids[i]].t_valid,
                                self.assertions[&aids[j]].t_valid,
                                frame.valid_at,
                            ) {
                                overlaps = true;
                            }
                        }
                    }
                    if overlaps {
                        errors.push(AxiomError::StrictSlotConflict {
                            conflicts: vec![SlotConflict {
                                kind: slot_key.kind(),
                                target_assertions: aids,
                                source_assertions: Vec::new(),
                            }],
                        });
                    }
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    fn maybe_auto_seal(&mut self) -> Result<(), EngineError> {
        if let Some(threshold) = self.config.auto_seal_threshold
            && threshold > 0
            && self.unsealed_assertions.len() >= threshold
        {
            self.seal_segment()?;
        }
        Ok(())
    }

    fn rebuild_all_frame_caches(&mut self) {
        self.frame_caches.clear();
        for (&fid, frame) in &self.frames {
            self.frame_caches
                .insert(fid, build_frame_cache(&self.index, frame));
        }
    }

    fn is_active_in_cache(
        &self,
        aid: AssertionId,
        cache: &FrameCache,
        valid_at: Option<i64>,
    ) -> bool {
        let Some(seq) = self.index.causal.seq_of(aid) else {
            return false;
        };
        if !cache.closure.contains(seq) || cache.superseded.contains(seq) {
            return false;
        }
        let assertion = &self.assertions[&aid];
        if assertion.op != AssertionOp::Assert {
            return false;
        }
        if let Some(t) = valid_at
            && !assertion.t_valid.contains(t)
        {
            return false;
        }
        true
    }

    fn prepare_stack_bitmaps(&self, stack: &FrameStack) -> Result<StackBitmaps<'_>, EngineError> {
        let mut layer_caches = Vec::with_capacity(stack.layers().len());
        let mut effective_valid = None;
        let mut combined = CausalBitmap::new();
        for &fid in stack.layers() {
            let frame = self
                .frames
                .get(&fid)
                .ok_or(AxiomError::FrameNotFound(fid))?;
            if frame.valid_at.is_some() {
                effective_valid = frame.valid_at;
            }
            let cache = &self.frame_caches[&fid];
            combined.union_with(&cache.closure);
            layer_caches.push(cache);
        }
        let combined_superseded = self.index.causal.superseded_bitmap_for_closure(&combined);
        Ok(StackBitmaps {
            layer_caches,
            effective_valid,
            combined,
            combined_superseded,
        })
    }

    fn is_active_in_stack(
        &self,
        aid: AssertionId,
        layer_caches: &[&FrameCache],
        combined: &CausalBitmap,
        combined_superseded: &CausalBitmap,
        effective_valid: Option<i64>,
        scope: Option<&VisibilityScope>,
    ) -> bool {
        let Some(seq) = self.index.causal.seq_of(aid) else {
            return false;
        };
        if !combined.contains(seq) || combined_superseded.contains(seq) {
            return false;
        }
        let assertion = &self.assertions[&aid];
        if assertion.op != AssertionOp::Assert {
            return false;
        }
        if let Some(t) = effective_valid
            && !assertion.t_valid.contains(t)
        {
            return false;
        }
        if scope.is_some_and(|s| !s.matches(assertion)) {
            return false;
        }
        let key = self.slots.slot_key_for(assertion);
        if matches!(key, SlotKey::Keyed { .. }) {
            let intro_layer = introducing_layer(layer_caches, seq);
            if let Some(slot_cands) = self.index.slot.candidates_for(&key) {
                for &other_id in slot_cands {
                    if other_id == aid {
                        continue;
                    }
                    let Some(other_seq) = self.index.causal.seq_of(other_id) else {
                        continue;
                    };
                    if !combined.contains(other_seq) || combined_superseded.contains(other_seq) {
                        continue;
                    }
                    let other = &self.assertions[&other_id];
                    if other.op != AssertionOp::Assert {
                        continue;
                    }
                    if let Some(t) = effective_valid
                        && !other.t_valid.contains(t)
                    {
                        continue;
                    }
                    if scope.is_some_and(|s| !s.matches(other)) {
                        continue;
                    }
                    if introducing_layer(layer_caches, other_seq) > intro_layer
                        && intervals_conflict(assertion.t_valid, other.t_valid, effective_valid)
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn is_active_in_closure(
        &self,
        aid: AssertionId,
        closure: &BTreeSet<AssertionId>,
        valid_at: Option<i64>,
    ) -> bool {
        if !closure.contains(&aid) {
            return false;
        }
        let assertion = &self.assertions[&aid];
        if assertion.op != AssertionOp::Assert {
            return false;
        }
        if let Some(t) = valid_at
            && !assertion.t_valid.contains(t)
        {
            return false;
        }
        !self.index.causal.is_superseded_in(aid, closure)
    }

    fn active_ids_in_closure(
        &self,
        closure: &BTreeSet<AssertionId>,
        valid_at: Option<i64>,
    ) -> Vec<AssertionId> {
        closure
            .iter()
            .copied()
            .filter(|&aid| self.is_active_in_closure(aid, closure, valid_at))
            .collect()
    }

    fn check_graph_acyclic(&self, use_supersedes: bool, errors: &mut Vec<AxiomError>) {
        let mut state: BTreeMap<AssertionId, u8> = BTreeMap::new();
        for &start in self.assertions.keys() {
            if state.get(&start).copied().unwrap_or(0) == 0 {
                self.dfs_cycle(start, use_supersedes, &mut state, errors);
            }
        }
    }

    fn dfs_cycle(
        &self,
        node: AssertionId,
        use_supersedes: bool,
        state: &mut BTreeMap<AssertionId, u8>,
        errors: &mut Vec<AxiomError>,
    ) {
        state.insert(node, 1);
        let a = &self.assertions[&node];
        let edges = if use_supersedes {
            &a.supersedes
        } else {
            &a.causes
        };
        for &next in edges {
            if !self.assertions.contains_key(&next) {
                continue;
            }
            match state.get(&next).copied().unwrap_or(0) {
                1 => errors.push(AxiomError::CausalCycle {
                    assertion: node,
                    target: next,
                }),
                0 => self.dfs_cycle(next, use_supersedes, state, errors),
                _ => {}
            }
        }
        state.insert(node, 2);
    }

    fn next_hlc_after(&mut self, parents: &[AssertionId]) -> Result<HlcTimestamp, EngineError> {
        let mut candidate = self.clock.clone();
        let mut ts = candidate.tick(candidate.current().physical_ms);
        for parent in parents {
            let parent_ts = self.assertions[parent].t_assert;
            if ts <= parent_ts {
                ts = candidate.observe(parent_ts, ts.physical_ms);
            }
            if ts <= parent_ts {
                return Err(EngineError::Core(AxiomError::ClockOverflow));
            }
        }
        self.clock = candidate;
        Ok(ts)
    }

    fn compute_lattice_resolution(
        &mut self,
        target_id: FrameId,
        slot_key: &SlotKey,
        all_ids: &[AssertionId],
        op: LatticeOp,
        merger_provenance: Identity,
    ) -> Result<Option<Assertion>, EngineError> {
        let kind = slot_key.kind();
        let slot_roles: BTreeSet<RoleId> = match slot_key {
            SlotKey::Keyed { components, .. } => components.iter().map(|(r, _)| *r).collect(),
            SlotKey::Unique { .. } => BTreeSet::new(),
        };

        if op == LatticeOp::UnionAtoms {
            return Ok(None);
        }

        let first = &self.assertions[&all_ids[0]];
        let mut merged_bindings = first.bindings.clone();
        let mut all_non_slot_roles = BTreeSet::new();
        for id in all_ids {
            for role in self.assertions[id].bindings.keys() {
                if !slot_roles.contains(role) {
                    all_non_slot_roles.insert(*role);
                }
            }
        }
        let mut differing_roles = Vec::new();
        for role in all_non_slot_roles {
            let all_equal = all_ids
                .iter()
                .all(|id| self.assertions[id].bindings.get(&role) == first.bindings.get(&role));
            if !all_equal {
                differing_roles.push(role);
            }
        }
        let target_role = match differing_roles.as_slice() {
            [] => match op {
                LatticeOp::MaxInt | LatticeOp::MinInt => None,
                LatticeOp::SumInt => {
                    let int_roles: Vec<RoleId> = first
                        .bindings
                        .iter()
                        .filter(|(r, a)| {
                            !slot_roles.contains(*r) && matches!(a, Atom::Lit(Literal::Int64(_)))
                        })
                        .map(|(r, _)| *r)
                        .collect();
                    if int_roles.len() != 1 {
                        return Err(EngineError::Core(AxiomError::InvalidLatticeMerge {
                            kind,
                            reason: format!(
                                "SumInt requires exactly 1 non-slot Int64 role, found {}",
                                int_roles.len()
                            ),
                        }));
                    }
                    Some(int_roles[0])
                }
                LatticeOp::UnionAtoms => unreachable!(),
            },
            [role] => Some(*role),
            _ => {
                return Err(EngineError::Core(AxiomError::InvalidLatticeMerge {
                    kind,
                    reason: format!(
                        "expected at most 1 differing non-slot role, found {}",
                        differing_roles.len()
                    ),
                }));
            }
        };

        if let Some(target_role) = target_role {
            let mut values = Vec::with_capacity(all_ids.len());
            for id in all_ids {
                match self.assertions[id].bindings.get(&target_role) {
                    Some(Atom::Lit(Literal::Int64(v))) => values.push(*v),
                    _ => {
                        return Err(EngineError::Core(AxiomError::InvalidLatticeMerge {
                            kind,
                            reason:
                                "lattice integer op requires Int64 bindings on conflicting role"
                                    .to_string(),
                        }));
                    }
                }
            }

            let merged_value = match op {
                LatticeOp::MaxInt => *values.iter().max().expect("non-empty"),
                LatticeOp::MinInt => *values.iter().min().expect("non-empty"),
                LatticeOp::SumInt => values.into_iter().fold(0i64, i64::saturating_add),
                LatticeOp::UnionAtoms => unreachable!(),
            };
            merged_bindings.insert(target_role, Atom::int64(merged_value));
        }

        let min_start = all_ids
            .iter()
            .map(|id| self.assertions[id].t_valid.start())
            .min()
            .expect("non-empty");
        let max_end = all_ids
            .iter()
            .map(|id| self.assertions[id].t_valid.end())
            .max()
            .expect("non-empty");
        let t_valid = ValidInterval::new(min_start, max_end)?;
        let res_hlc = self.next_hlc_after(all_ids)?;
        let res_aid = AssertionId::for_merge_resolution(target_id, kind, all_ids);

        Ok(Some(Assertion {
            aid: res_aid,
            kind,
            op: AssertionOp::Assert,
            bindings: merged_bindings,
            supersedes: all_ids.iter().copied().collect(),
            causes: all_ids.iter().copied().collect(),
            t_valid,
            t_assert: res_hlc,
            provenance: merger_provenance,
        }))
    }
}

fn compute_lattice_with_lookup<'a, F>(
    target_id: FrameId,
    slot_key: &SlotKey,
    all_ids: &[AssertionId],
    op: LatticeOp,
    merger_provenance: Identity,
    lookup: F,
    clock: &mut HlcClock,
) -> Result<Option<Assertion>, EngineError>
where
    F: Fn(AssertionId) -> &'a Assertion,
{
    let kind = slot_key.kind();
    let slot_roles: BTreeSet<RoleId> = match slot_key {
        SlotKey::Keyed { components, .. } => components.iter().map(|(r, _)| *r).collect(),
        SlotKey::Unique { .. } => BTreeSet::new(),
    };
    if op == LatticeOp::UnionAtoms {
        return Ok(None);
    }

    let first = lookup(all_ids[0]);
    let mut merged_bindings = first.bindings.clone();
    let mut all_non_slot_roles = BTreeSet::new();
    for &id in all_ids {
        for role in lookup(id).bindings.keys() {
            if !slot_roles.contains(role) {
                all_non_slot_roles.insert(*role);
            }
        }
    }
    let mut differing_roles = Vec::new();
    for role in all_non_slot_roles {
        let all_equal = all_ids
            .iter()
            .all(|&id| lookup(id).bindings.get(&role) == first.bindings.get(&role));
        if !all_equal {
            differing_roles.push(role);
        }
    }
    let target_role = match differing_roles.as_slice() {
        [] => match op {
            LatticeOp::MaxInt | LatticeOp::MinInt => None,
            LatticeOp::SumInt => {
                let int_roles: Vec<RoleId> = first
                    .bindings
                    .iter()
                    .filter(|(r, a)| {
                        !slot_roles.contains(*r) && matches!(a, Atom::Lit(Literal::Int64(_)))
                    })
                    .map(|(r, _)| *r)
                    .collect();
                if int_roles.len() != 1 {
                    return Err(EngineError::Core(AxiomError::InvalidLatticeMerge {
                        kind,
                        reason: format!(
                            "SumInt requires exactly 1 non-slot Int64 role, found {}",
                            int_roles.len()
                        ),
                    }));
                }
                Some(int_roles[0])
            }
            LatticeOp::UnionAtoms => unreachable!(),
        },
        [role] => Some(*role),
        _ => {
            return Err(EngineError::Core(AxiomError::InvalidLatticeMerge {
                kind,
                reason: format!(
                    "expected at most 1 differing non-slot role, found {}",
                    differing_roles.len()
                ),
            }));
        }
    };

    if let Some(target_role) = target_role {
        let mut values = Vec::with_capacity(all_ids.len());
        for &id in all_ids {
            match lookup(id).bindings.get(&target_role) {
                Some(Atom::Lit(Literal::Int64(v))) => values.push(*v),
                _ => {
                    return Err(EngineError::Core(AxiomError::InvalidLatticeMerge {
                        kind,
                        reason: "lattice integer op requires Int64 bindings on conflicting role"
                            .to_string(),
                    }));
                }
            }
        }
        let merged_value = match op {
            LatticeOp::MaxInt => *values.iter().max().expect("non-empty"),
            LatticeOp::MinInt => *values.iter().min().expect("non-empty"),
            LatticeOp::SumInt => values.into_iter().fold(0i64, i64::saturating_add),
            LatticeOp::UnionAtoms => unreachable!(),
        };
        merged_bindings.insert(target_role, Atom::int64(merged_value));
    }

    let min_start = all_ids
        .iter()
        .map(|&id| lookup(id).t_valid.start())
        .min()
        .expect("non-empty");
    let max_end = all_ids
        .iter()
        .map(|&id| lookup(id).t_valid.end())
        .max()
        .expect("non-empty");
    let t_valid = ValidInterval::new(min_start, max_end)?;
    let mut res_hlc = clock.tick(clock.current().physical_ms);
    for &id in all_ids {
        let pts = lookup(id).t_assert;
        if res_hlc <= pts {
            res_hlc = clock.observe(pts, res_hlc.physical_ms);
        }
    }
    let res_aid = AssertionId::for_merge_resolution(target_id, kind, all_ids);

    Ok(Some(Assertion {
        aid: res_aid,
        kind,
        op: AssertionOp::Assert,
        bindings: merged_bindings,
        supersedes: all_ids.iter().copied().collect(),
        causes: all_ids.iter().copied().collect(),
        t_valid,
        t_assert: res_hlc,
        provenance: merger_provenance,
    }))
}

fn introducing_layer(layer_caches: &[&FrameCache], seq: axiom_index::SeqId) -> usize {
    for (idx, cache) in layer_caches.iter().enumerate() {
        if cache.closure.contains(seq) {
            return idx;
        }
    }
    layer_caches.len().saturating_sub(1)
}

fn overlap_components(
    target_diverged: &[AssertionId],
    source_diverged: &[AssertionId],
    assertions: &BTreeMap<AssertionId, Assertion>,
    valid_at: Option<i64>,
) -> Vec<(Vec<AssertionId>, Vec<AssertionId>)> {
    let t_len = target_diverged.len();
    let total = t_len + source_diverged.len();
    let mut visited = vec![false; total];
    let mut out = Vec::new();
    let get_id = |idx: usize| -> AssertionId {
        if idx < t_len {
            target_diverged[idx]
        } else {
            source_diverged[idx - t_len]
        }
    };
    for start in 0..total {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut queue = vec![start];
        let mut comp_t = Vec::new();
        let mut comp_s = Vec::new();
        while let Some(cur) = queue.pop() {
            let cur_id = get_id(cur);
            if cur < t_len {
                comp_t.push(cur_id);
            } else {
                comp_s.push(cur_id);
            }
            let cur_valid = assertions[&cur_id].t_valid;
            for nxt in 0..total {
                if !visited[nxt] {
                    let nxt_valid = assertions[&get_id(nxt)].t_valid;
                    if intervals_conflict(cur_valid, nxt_valid, valid_at) {
                        visited[nxt] = true;
                        queue.push(nxt);
                    }
                }
            }
        }
        if !comp_t.is_empty() && !comp_s.is_empty() {
            out.push((comp_t, comp_s));
        }
    }
    out
}

fn intervals_conflict(a: ValidInterval, b: ValidInterval, valid_at: Option<i64>) -> bool {
    match valid_at {
        Some(t) => a.contains(t) && b.contains(t),
        None => a.overlaps(b),
    }
}

fn derive_seq_assertion_id(
    tag: &[u8],
    frame: FrameId,
    seq_id: Identity,
    ts: HlcTimestamp,
    actor: Identity,
    anchor: Option<AssertionId>,
) -> AssertionId {
    const FNV_OFFSET_BASIS_128: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const FNV_PRIME_128: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = FNV_OFFSET_BASIS_128;
    let feed = |h: &mut u128, bytes: &[u8]| {
        for &b in bytes {
            *h ^= b as u128;
            *h = h.wrapping_mul(FNV_PRIME_128);
        }
    };
    feed(&mut hash, tag);
    feed(&mut hash, &frame.to_le_bytes());
    feed(&mut hash, &seq_id.to_le_bytes());
    feed(&mut hash, &ts.to_le_bytes());
    feed(&mut hash, &actor.to_le_bytes());
    if let Some(a) = anchor {
        feed(&mut hash, &[1]);
        feed(&mut hash, &a.to_le_bytes());
    } else {
        feed(&mut hash, &[0]);
    }
    AssertionId::from_u128(hash)
}

fn collect_live_blob_hashes<'a, I: Iterator<Item = &'a Assertion>>(
    assertions: I,
) -> HashSet<[u8; 32]> {
    let mut live = HashSet::new();
    for a in assertions {
        for atom in a.bindings.values() {
            if let Atom::Lit(Literal::BlobRef { sha256, .. }) = atom {
                live.insert(*sha256);
            }
        }
    }
    live
}

fn build_frame_cache(index: &MultiAxisIndex, frame: &Frame) -> FrameCache {
    let closure = index
        .causal
        .closure_bitmap_from(frame.cut.iter().chain(frame.overlay.iter()).copied());
    let superseded = index.causal.superseded_bitmap_for_closure(&closure);
    let closure_set: BTreeSet<AssertionId> = closure
        .iter()
        .filter_map(|seq| index.causal.aid_of(seq))
        .collect();
    let frontier_tips = index.causal.frontier_of(&closure_set).tips().clone();
    FrameCache {
        closure,
        superseded,
        frontier_tips,
    }
}

fn apply_assertion_to_cache(index: &MultiAxisIndex, cache: &mut FrameCache, assertion: &Assertion) {
    if let Some(seq) = index.causal.seq_of(assertion.aid) {
        cache.closure.insert(seq);
    }
    for &sup in &assertion.supersedes {
        if let Some(sup_seq) = index.causal.seq_of(sup) {
            cache.superseded.insert(sup_seq);
        }
        cache.frontier_tips.remove(&sup);
    }
    for &cause in &assertion.causes {
        cache.frontier_tips.remove(&cause);
    }
    cache.frontier_tips.insert(assertion.aid);
}
