use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::assertion::{Assertion, AssertionOp};
use crate::atom::{Atom, Literal};
use crate::error::{AxiomError, SlotConflict};
use crate::frame::{CausalFrontier, Frame, LatticeOp, PolicyTable, ResolutionPolicy};
use crate::id::{AssertionId, FrameId, Identity, KindId, PolicyId, RoleId};
use crate::slot::{SlotKey, SlotSchemaRegistry};
use crate::time::{HlcClock, HlcTimestamp, ValidInterval};

/// Projected entity/document view inside a specific `Frame`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentProjection {
    pub entity: Identity,
    pub frame: FrameId,
    /// Active bindings keyed by `(kind, role)` where `entity` participates in the assertion.
    pub fields: BTreeMap<(KindId, RoleId), Vec<Atom>>,
    pub active_assertions: Vec<AssertionId>,
}

/// A single entry in an entity's causal/temporal timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    pub assertion: Assertion,
    pub active_in_frame: bool,
}

/// Exact structural diff between two `Frame`s computed without scanning shared ancestry
/// beyond the symmetric difference of their closures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameDiff {
    pub left: FrameId,
    pub right: FrameId,
    /// Assertions present in `right` but not `left` (`op == Assert`).
    pub added: Vec<AssertionId>,
    /// Assertions present in `right` but not `left` (`op == Retract`).
    pub retracted: Vec<AssertionId>,
    /// Assertions visible in `left` that are superseded by assertions in `right \ left`.
    pub superseded: Vec<AssertionId>,
    /// Assertions present in `left` but not `right` (`op == Assert`).
    pub removed_from_right_view: Vec<AssertionId>,
}

/// Summary returned by a successful [`MemoryFabric::merge`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeReport {
    pub target: FrameId,
    pub source: FrameId,
    pub imported_assertions: Vec<AssertionId>,
    pub resolution_assertions: Vec<AssertionId>,
    pub coexisting_conflicts: Vec<SlotConflict>,
}

/// Pure in-memory reference implementation of Axiom's Causal Hyper-Fabric model.
///
/// Serves both as M1.1's executable formal specification and as the correctness
/// oracle for later storage, indexing, and fault-injection crates (`axiom-sim`).
#[derive(Debug, Clone)]
pub struct MemoryFabric {
    main_frame: FrameId,
    default_policy: PolicyId,
    assertions: BTreeMap<AssertionId, Assertion>,
    frames: BTreeMap<FrameId, Frame>,
    pub slots: SlotSchemaRegistry,
    pub policies: PolicyTable,
}

impl Default for MemoryFabric {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryFabric {
    /// Creates an empty fabric initialized with a root `Main` frame and `Strict` default policy.
    pub fn new() -> Self {
        let main_frame = FrameId::from_label("frame:main");
        let default_policy = PolicyId::from_label("policy:default");
        let mut frames = BTreeMap::new();
        frames.insert(
            main_frame,
            Frame {
                fid: main_frame,
                base: None,
                cut: CausalFrontier::empty(),
                overlay: BTreeSet::new(),
                valid_at: None,
                policy: default_policy,
                read_only: false,
            },
        );
        Self {
            main_frame,
            default_policy,
            assertions: BTreeMap::new(),
            frames,
            slots: SlotSchemaRegistry::default(),
            policies: PolicyTable::default(),
        }
    }

    pub const fn main_frame(&self) -> FrameId {
        self.main_frame
    }

    pub const fn default_policy(&self) -> PolicyId {
        self.default_policy
    }

    pub fn get_frame(&self, fid: FrameId) -> Option<&Frame> {
        self.frames.get(&fid)
    }

    pub fn get_assertion(&self, aid: AssertionId) -> Option<&Assertion> {
        self.assertions.get(&aid)
    }

    pub fn set_frame_policy(&mut self, fid: FrameId, policy: PolicyId) -> Result<(), AxiomError> {
        let frame = self
            .frames
            .get_mut(&fid)
            .ok_or(AxiomError::FrameNotFound(fid))?;
        if frame.read_only {
            return Err(AxiomError::ReadOnlyPinnedFrame(fid));
        }
        frame.policy = policy;
        Ok(())
    }

    /// Appends an immutable `Assertion` to `frame_id`, enforcing Axioms 1, 2, 3, 4, 6, 7, and 8.
    pub fn append(&mut self, frame_id: FrameId, assertion: Assertion) -> Result<(), AxiomError> {
        let (policy_id, valid_at) = {
            let frame = self
                .frames
                .get(&frame_id)
                .ok_or(AxiomError::FrameNotFound(frame_id))?;
            if frame.read_only {
                return Err(AxiomError::ReadOnlyPinnedFrame(frame_id));
            }
            (frame.policy, frame.valid_at)
        };

        // Local checks: non-empty bindings, no self-edges, valid interval (Axiom 7).
        assertion.validate_local()?;

        // Axiom 1: Immutability (no overwriting existing AssertionId).
        if self.assertions.contains_key(&assertion.aid) {
            return Err(AxiomError::DuplicateAssertion(assertion.aid));
        }

        let reachable = self.reachable_ids(frame_id)?;

        // Axiom 3 (causal closure) & Axiom 6 (strict HLC monotonicity) on both links.
        for parent_id in assertion.supersedes.iter().chain(assertion.causes.iter()) {
            if !reachable.contains(parent_id) {
                return Err(AxiomError::DanglingSupersession {
                    assertion: assertion.aid,
                    missing: *parent_id,
                });
            }
            let parent = self
                .assertions
                .get(parent_id)
                .ok_or(AxiomError::AssertionNotFound(*parent_id))?;
            if assertion.t_assert <= parent.t_assert {
                return Err(AxiomError::NonMonotonicAssertionTime {
                    assertion: assertion.aid,
                    child_time: assertion.t_assert,
                    parent: *parent_id,
                    parent_time: parent.t_assert,
                });
            }
        }

        // Axiom 8: Slot-Key conflict check under Strict policy.
        if assertion.op == AssertionOp::Assert
            && self.policies.resolve(policy_id, assertion.kind) == ResolutionPolicy::Strict
        {
            let new_key = self.slots.slot_key_for(&assertion);
            if matches!(new_key, SlotKey::Keyed { .. }) {
                let mut conflicts = Vec::new();
                for existing_id in self.active_ids_in_closure(&reachable, valid_at) {
                    if assertion.supersedes.contains(&existing_id) {
                        continue;
                    }
                    let existing = &self.assertions[&existing_id];
                    if existing.kind == assertion.kind
                        && self.slots.slot_key_for(existing) == new_key
                        && intervals_conflict(existing.t_valid, assertion.t_valid, valid_at)
                    {
                        conflicts.push(existing_id);
                    }
                }
                if !conflicts.is_empty() {
                    return Err(AxiomError::StrictSlotConflict {
                        conflicts: vec![SlotConflict {
                            kind: assertion.kind,
                            target_assertions: conflicts,
                            source_assertions: vec![assertion.aid],
                        }],
                    });
                }
            }
        }

        let aid = assertion.aid;
        self.assertions.insert(aid, assertion);
        // Axiom 4: Only mutate the target frame's overlay; parent and siblings stay untouched.
        if let Some(frame) = self.frames.get_mut(&frame_id) {
            frame.overlay.insert(aid);
        }
        Ok(())
    }

    /// **Fork (`fork(F)`):** O(1) logical branch snapping `base`'s current causal frontier.
    pub fn fork(&mut self, base_id: FrameId, new_fid: FrameId) -> Result<FrameId, AxiomError> {
        if self.frames.contains_key(&new_fid) {
            return Err(AxiomError::DuplicateFrame(new_fid));
        }
        let base = self
            .frames
            .get(&base_id)
            .ok_or(AxiomError::FrameNotFound(base_id))?;
        let policy = base.policy;
        let valid_at = base.valid_at;
        let cut = self.current_frontier(base_id)?;

        self.frames.insert(
            new_fid,
            Frame {
                fid: new_fid,
                base: Some(base_id),
                cut,
                overlay: BTreeSet::new(),
                valid_at,
                policy,
                read_only: false,
            },
        );
        Ok(new_fid)
    }

    /// **Pin (`pin(F, cut, valid_at)`):** Creates a read-only historical frame anchored
    /// to an optional causal cut (or `base`'s current frontier) and optional domain valid-time.
    pub fn pin(
        &mut self,
        base_id: FrameId,
        pinned_fid: FrameId,
        cut: Option<CausalFrontier>,
        valid_at: Option<i64>,
    ) -> Result<FrameId, AxiomError> {
        if self.frames.contains_key(&pinned_fid) {
            return Err(AxiomError::DuplicateFrame(pinned_fid));
        }
        let policy = self
            .frames
            .get(&base_id)
            .ok_or(AxiomError::FrameNotFound(base_id))?
            .policy;
        let chosen_cut = match cut {
            Some(c) => {
                for aid in c.iter() {
                    if !self.assertions.contains_key(aid) {
                        return Err(AxiomError::AssertionNotFound(*aid));
                    }
                }
                c
            }
            None => self.current_frontier(base_id)?,
        };

        self.frames.insert(
            pinned_fid,
            Frame {
                fid: pinned_fid,
                base: Some(base_id),
                cut: chosen_cut,
                overlay: BTreeSet::new(),
                valid_at,
                policy,
                read_only: true,
            },
        );
        Ok(pinned_fid)
    }

    /// Computes the current minimal frontier tip set for `frame_id`.
    pub fn current_frontier(&self, frame_id: FrameId) -> Result<CausalFrontier, AxiomError> {
        let closure = self.reachable_ids(frame_id)?;
        Ok(self.frontier_of_closure(&closure))
    }

    /// Returns all assertion IDs in the causal closure of `frame_id`.
    pub fn reachable_ids(&self, frame_id: FrameId) -> Result<BTreeSet<AssertionId>, AxiomError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?;
        let mut visited = BTreeSet::new();
        let mut queue: VecDeque<AssertionId> = frame
            .cut
            .iter()
            .chain(frame.overlay.iter())
            .copied()
            .collect();

        while let Some(aid) = queue.pop_front() {
            if !visited.insert(aid) {
                continue;
            }
            let Some(assertion) = self.assertions.get(&aid) else {
                return Err(AxiomError::AssertionNotFound(aid));
            };
            for parent in assertion.supersedes.iter().chain(assertion.causes.iter()) {
                if !visited.contains(parent) {
                    queue.push_back(*parent);
                }
            }
        }
        Ok(visited)
    }

    /// Evaluates the 4-Condition Active State Rule for a single assertion inside `frame_id`.
    pub fn is_active(&self, frame_id: FrameId, aid: AssertionId) -> Result<bool, AxiomError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?;
        let reachable = self.reachable_ids(frame_id)?;
        if !reachable.contains(&aid) {
            return Ok(false);
        }
        let assertion = &self.assertions[&aid];
        if assertion.op != AssertionOp::Assert {
            return Ok(false);
        }
        if let Some(t) = frame.valid_at
            && !assertion.t_valid.contains(t)
        {
            return Ok(false);
        }
        let superseded = reachable
            .iter()
            .any(|other_id| self.assertions[other_id].supersedes.contains(&aid));
        Ok(!superseded)
    }

    /// Returns all active assertions visible in `frame_id`.
    pub fn active_assertions(&self, frame_id: FrameId) -> Result<Vec<&Assertion>, AxiomError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let reachable = self.reachable_ids(frame_id)?;
        Ok(self
            .active_ids_in_closure(&reachable, valid_at)
            .into_iter()
            .map(|aid| &self.assertions[&aid])
            .collect())
    }

    /// **Overlay (`F_base ⊕ F_top`):** Computes active assertions when stacking `top_id`
    /// over `base_id`. Assertions unique to `top_id` take precedence on matching Slot Keys.
    pub fn overlay_active(
        &self,
        base_id: FrameId,
        top_id: FrameId,
    ) -> Result<Vec<&Assertion>, AxiomError> {
        let base_valid = self
            .frames
            .get(&base_id)
            .ok_or(AxiomError::FrameNotFound(base_id))?
            .valid_at;
        let top_valid = self
            .frames
            .get(&top_id)
            .ok_or(AxiomError::FrameNotFound(top_id))?
            .valid_at;
        let effective_valid = top_valid.or(base_valid);

        let base_set = self.reachable_ids(base_id)?;
        let top_set = self.reachable_ids(top_id)?;
        let combined: BTreeSet<AssertionId> = base_set.union(&top_set).copied().collect();
        let active_combined = self.active_ids_in_closure(&combined, effective_valid);

        // Identify Slot Keys overridden by assertions local to `top_set \ base_set`.
        let mut overridden_slots: BTreeSet<SlotKey> = BTreeSet::new();
        for aid in &active_combined {
            if top_set.contains(aid) && !base_set.contains(aid) {
                let key = self.slots.slot_key_for(&self.assertions[aid]);
                if matches!(key, SlotKey::Keyed { .. }) {
                    overridden_slots.insert(key);
                }
            }
        }

        let mut result = Vec::new();
        for aid in active_combined {
            let assertion = &self.assertions[&aid];
            let is_top_local = top_set.contains(&aid) && !base_set.contains(&aid);
            if !is_top_local && overridden_slots.contains(&self.slots.slot_key_for(assertion)) {
                continue;
            }
            result.push(assertion);
        }
        Ok(result)
    }

    /// **Diff (`diff(left, right)`):** Computes the exact minimal delta between two frames.
    pub fn diff(&self, left_id: FrameId, right_id: FrameId) -> Result<FrameDiff, AxiomError> {
        let left_set = self.reachable_ids(left_id)?;
        let right_set = self.reachable_ids(right_id)?;

        let mut added = Vec::new();
        let mut retracted = Vec::new();
        let mut superseded_set = BTreeSet::new();

        for aid in right_set.difference(&left_set) {
            let assertion = &self.assertions[aid];
            match assertion.op {
                AssertionOp::Assert => added.push(*aid),
                AssertionOp::Retract => retracted.push(*aid),
            }
            for target in &assertion.supersedes {
                if left_set.contains(target) {
                    superseded_set.insert(*target);
                }
            }
        }

        let removed_from_right_view = left_set
            .difference(&right_set)
            .copied()
            .filter(|aid| self.assertions[aid].op == AssertionOp::Assert)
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

    /// **Merge (`merge(target, source)`):** Three-way causal merge using the LCA closure
    /// and `target`'s configured [`ResolutionPolicy`] per `KindId`.
    pub fn merge(
        &mut self,
        target_id: FrameId,
        source_id: FrameId,
        merger_provenance: Identity,
        clock: &mut HlcClock,
    ) -> Result<MergeReport, AxiomError> {
        let (target_policy, target_valid_at) = {
            let target = self
                .frames
                .get(&target_id)
                .ok_or(AxiomError::FrameNotFound(target_id))?;
            if target.read_only {
                return Err(AxiomError::ReadOnlyPinnedFrame(target_id));
            }
            (target.policy, target.valid_at)
        };
        if !self.frames.contains_key(&source_id) {
            return Err(AxiomError::FrameNotFound(source_id));
        }

        let target_set = self.reachable_ids(target_id)?;
        let source_set = self.reachable_ids(source_id)?;
        let lca_set: BTreeSet<AssertionId> =
            target_set.intersection(&source_set).copied().collect();
        let combined: BTreeSet<AssertionId> = target_set.union(&source_set).copied().collect();
        let imported: Vec<AssertionId> = source_set.difference(&target_set).copied().collect();

        // Group active combined assertions by SlotKey.
        let mut by_slot: BTreeMap<SlotKey, Vec<AssertionId>> = BTreeMap::new();
        for aid in self.active_ids_in_closure(&combined, target_valid_at) {
            let key = self.slots.slot_key_for(&self.assertions[&aid]);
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
            // Partition diverged claims into connected overlap components so disjoint
            // valid-time assertions on the same slot are never merged or dropped together.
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
                        let winner_kind = winner.kind;
                        let winner_bindings = winner.bindings.clone();
                        let winner_valid = winner.t_valid;
                        let res_hlc = self.next_hlc_after(&all_ids, clock);
                        let res_aid =
                            AssertionId::for_merge_resolution(target_id, winner_kind, &all_ids);
                        let res = Assertion {
                            aid: res_aid,
                            kind: winner_kind,
                            op: AssertionOp::Assert,
                            bindings: winner_bindings,
                            supersedes: all_ids.iter().copied().collect(),
                            causes: all_ids.into_iter().collect(),
                            t_valid: winner_valid,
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
                            clock,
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
            return Err(AxiomError::StrictSlotConflict {
                conflicts: strict_conflicts,
            });
        }

        for res in &pending_resolutions {
            if self.assertions.contains_key(&res.aid) {
                return Err(AxiomError::DuplicateAssertion(res.aid));
            }
        }

        let mut resolution_assertions = Vec::with_capacity(pending_resolutions.len());
        for res in pending_resolutions {
            let aid = res.aid;
            self.assertions.insert(aid, res);
            resolution_assertions.push(aid);
        }

        if let Some(target) = self.frames.get_mut(&target_id) {
            target.overlay.extend(imported.iter().copied());
            target.overlay.extend(resolution_assertions.iter().copied());
        }

        Ok(MergeReport {
            target: target_id,
            source: source_id,
            imported_assertions: imported,
            resolution_assertions,
            coexisting_conflicts,
        })
    }

    /// **Document Projection:** Collects all active assertions referencing `entity` in `frame_id`.
    pub fn project_document(
        &self,
        frame_id: FrameId,
        entity: Identity,
    ) -> Result<DocumentProjection, AxiomError> {
        let mut fields: BTreeMap<(KindId, RoleId), Vec<Atom>> = BTreeMap::new();
        let mut active_assertions = Vec::new();
        let subject_role = self.slots.subject_role();

        for assertion in self.active_assertions(frame_id)? {
            if !assertion.references_identity(entity) {
                continue;
            }
            active_assertions.push(assertion.aid);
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

        Ok(DocumentProjection {
            entity,
            frame: frame_id,
            fields,
            active_assertions,
        })
    }

    /// **Hypergraph Neighborhood Projection:** Returns active n-ary assertions where `role` binds `atom`.
    pub fn project_hypergraph(
        &self,
        frame_id: FrameId,
        role: RoleId,
        atom: &Atom,
    ) -> Result<Vec<&Assertion>, AxiomError> {
        let mut matches = Vec::new();
        for assertion in self.active_assertions(frame_id)? {
            if assertion.bindings.get(&role) == Some(atom) {
                matches.push(assertion);
            }
        }
        Ok(matches)
    }

    /// **Timeline Projection:** Returns every assertion (both `Assert` and `Retract`)
    /// referencing `entity` in `frame_id`, ordered by `(t_assert, aid)`.
    pub fn project_timeline(
        &self,
        frame_id: FrameId,
        entity: Identity,
    ) -> Result<Vec<TimelineEntry>, AxiomError> {
        let valid_at = self
            .frames
            .get(&frame_id)
            .ok_or(AxiomError::FrameNotFound(frame_id))?
            .valid_at;
        let reachable = self.reachable_ids(frame_id)?;
        let active_set: BTreeSet<AssertionId> = self
            .active_ids_in_closure(&reachable, valid_at)
            .into_iter()
            .collect();

        let mut entries: Vec<TimelineEntry> = reachable
            .into_iter()
            .map(|aid| &self.assertions[&aid])
            .filter(|a| a.references_identity(entity))
            .map(|a| TimelineEntry {
                assertion: a.clone(),
                active_in_frame: active_set.contains(&a.aid),
            })
            .collect();

        entries.sort_by_key(|e| (e.assertion.t_assert, e.assertion.aid));
        Ok(entries)
    }

    /// **Lineage Query:** Traverses the `causes` DAG backwards from `aid` inside `frame_id`.
    /// Does not confuse `supersedes` with causal lineage.
    pub fn trace_lineage(
        &self,
        frame_id: FrameId,
        aid: AssertionId,
    ) -> Result<Vec<&Assertion>, AxiomError> {
        let reachable = self.reachable_ids(frame_id)?;
        if !reachable.contains(&aid) {
            return Err(AxiomError::AssertionNotFound(aid));
        }
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::from([aid]);
        let mut lineage = Vec::new();

        while let Some(current) = queue.pop_front() {
            if !visited.insert(current) {
                continue;
            }
            let assertion = &self.assertions[&current];
            lineage.push(assertion);
            for cause in &assertion.causes {
                if reachable.contains(cause) && !visited.contains(cause) {
                    queue.push_back(*cause);
                }
            }
        }
        Ok(lineage)
    }

    /// Audits the entire fabric state against Axioms 1, 2, 3, 6, 7, and 8.
    pub fn verify_all_axioms(&self) -> Result<(), Vec<AxiomError>> {
        let mut errors = Vec::new();

        // Axiom 2 (acyclicity), 6 (monotonicity), 7 (valid interval), local validity.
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

        // Explicit 3-color DFS cycle detection for both graphs independently (Axiom 2).
        self.check_graph_acyclic(true, &mut errors);
        self.check_graph_acyclic(false, &mut errors);

        // Axiom 3 (causal closure) and Axiom 8 (strict slot-key uniqueness) per frame.
        for frame in self.frames.values() {
            let reachable = match self.reachable_ids(frame.fid) {
                Ok(set) => set,
                Err(err) => {
                    errors.push(err);
                    continue;
                }
            };
            for aid in &reachable {
                let a = &self.assertions[aid];
                for dep in a.supersedes.iter().chain(a.causes.iter()) {
                    if !reachable.contains(dep) {
                        errors.push(AxiomError::DanglingSupersession {
                            assertion: *aid,
                            missing: *dep,
                        });
                    }
                }
            }

            let mut by_slot: BTreeMap<SlotKey, Vec<AssertionId>> = BTreeMap::new();
            for aid in self.active_ids_in_closure(&reachable, frame.valid_at) {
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

    fn active_ids_in_closure(
        &self,
        closure: &BTreeSet<AssertionId>,
        valid_at: Option<i64>,
    ) -> Vec<AssertionId> {
        let mut superseded = BTreeSet::new();
        for aid in closure {
            for target in &self.assertions[aid].supersedes {
                if closure.contains(target) {
                    superseded.insert(*target);
                }
            }
        }

        closure
            .iter()
            .copied()
            .filter(|aid| {
                if superseded.contains(aid) {
                    return false;
                }
                let a = &self.assertions[aid];
                if a.op != AssertionOp::Assert {
                    return false;
                }
                if let Some(t) = valid_at {
                    return a.t_valid.contains(t);
                }
                true
            })
            .collect()
    }

    fn frontier_of_closure(&self, closure: &BTreeSet<AssertionId>) -> CausalFrontier {
        let mut referenced = BTreeSet::new();
        for aid in closure {
            let a = &self.assertions[aid];
            for dep in a.supersedes.iter().chain(a.causes.iter()) {
                if closure.contains(dep) {
                    referenced.insert(*dep);
                }
            }
        }
        CausalFrontier::from_tips(
            closure
                .iter()
                .copied()
                .filter(|id| !referenced.contains(id)),
        )
    }

    fn check_graph_acyclic(&self, use_supersedes: bool, errors: &mut Vec<AxiomError>) {
        // 0 = unvisited, 1 = visiting, 2 = done
        let mut state: BTreeMap<AssertionId, u8> = BTreeMap::new();

        for &start in self.assertions.keys() {
            if state.get(&start).copied().unwrap_or(0) != 0 {
                continue;
            }
            self.dfs_cycle(start, use_supersedes, &mut state, errors);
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
        let assertion = &self.assertions[&node];
        let edges = if use_supersedes {
            &assertion.supersedes
        } else {
            &assertion.causes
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

    fn next_hlc_after(&self, parents: &[AssertionId], clock: &mut HlcClock) -> HlcTimestamp {
        let mut ts = clock.tick(clock.current().physical_ms);
        for parent in parents {
            let parent_ts = self.assertions[parent].t_assert;
            if ts <= parent_ts {
                ts = clock.observe(parent_ts, ts.physical_ms);
            }
        }
        ts
    }

    fn compute_lattice_resolution(
        &mut self,
        target_id: FrameId,
        slot_key: &SlotKey,
        all_ids: &[AssertionId],
        op: LatticeOp,
        merger_provenance: Identity,
        clock: &mut HlcClock,
    ) -> Result<Option<Assertion>, AxiomError> {
        let kind = slot_key.kind();
        let slot_roles: BTreeSet<RoleId> = match slot_key {
            SlotKey::Keyed { components, .. } => components.iter().map(|(r, _)| *r).collect(),
            SlotKey::Unique { .. } => BTreeSet::new(),
        };

        if op == LatticeOp::UnionAtoms {
            // Retain all distinct assertions under UnionAtoms (epistemic set-union).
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
                        return Err(AxiomError::InvalidLatticeMerge {
                            kind,
                            reason: format!(
                                "SumInt requires exactly 1 non-slot Int64 role, found {}",
                                int_roles.len()
                            ),
                        });
                    }
                    Some(int_roles[0])
                }
                LatticeOp::UnionAtoms => unreachable!(),
            },
            [role] => Some(*role),
            _ => {
                return Err(AxiomError::InvalidLatticeMerge {
                    kind,
                    reason: format!(
                        "expected at most 1 differing non-slot role, found {}",
                        differing_roles.len()
                    ),
                });
            }
        };

        if let Some(target_role) = target_role {
            let mut values = Vec::with_capacity(all_ids.len());
            for id in all_ids {
                match self.assertions[id].bindings.get(&target_role) {
                    Some(Atom::Lit(Literal::Int64(v))) => values.push(*v),
                    _ => {
                        return Err(AxiomError::InvalidLatticeMerge {
                            kind,
                            reason:
                                "lattice integer op requires Int64 bindings on conflicting role"
                                    .to_string(),
                        });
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
        let res_hlc = self.next_hlc_after(all_ids, clock);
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
