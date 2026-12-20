//! Lockstep simulation runner comparing `AxiomEngine<MemVfs>` against `MemoryFabric`.

use std::collections::BTreeMap;

use axiom_core::{
    Assertion, AssertionId, AssertionOp, Atom, FrameId, HlcClock, Identity, KindId, LatticeOp,
    MemoryFabric, PolicyId, ResolutionPolicy, RoleId, SlotKeySpec, ValidInterval,
};
use axiom_engine::{AxiomEngine, EngineConfig, EngineError};
use axiom_storage::{MemVfs, StorageError, Vfs, WAL_FILENAME};

use crate::rng::SimRng;
use crate::workload::{SimConfig, SimStats};

struct SimSchema {
    r_subject: RoleId,
    r_value: RoleId,
    r_parent: RoleId,
    r_child: RoleId,
    r_actor: RoleId,
    r_target: RoleId,
    k_strict_attr: KindId,
    k_lww_attr: KindId,
    k_coexist_attr: KindId,
    k_score: KindId,
    k_contains: KindId,
    k_event: KindId,
    p_mixed: PolicyId,
    actor: Identity,
}

impl SimSchema {
    fn new() -> Self {
        Self {
            r_subject: RoleId::from_label("subject"),
            r_value: RoleId::from_label("value"),
            r_parent: RoleId::from_label("parent"),
            r_child: RoleId::from_label("child"),
            r_actor: RoleId::from_label("actor"),
            r_target: RoleId::from_label("target"),
            k_strict_attr: KindId::from_label("attr:strict"),
            k_lww_attr: KindId::from_label("attr:lww"),
            k_coexist_attr: KindId::from_label("attr:coexist"),
            k_score: KindId::from_label("attr:score"),
            k_contains: KindId::from_label("rel:contains"),
            k_event: KindId::from_label("event:log"),
            p_mixed: PolicyId::from_label("policy:mixed"),
            actor: Identity::from_label("actor:sim"),
        }
    }

    fn apply_to_oracle(&self, oracle: &mut MemoryFabric) {
        oracle.slots.register(
            self.k_contains,
            SlotKeySpec::roles([self.r_parent, self.r_child]),
        );
        oracle
            .slots
            .register(self.k_event, SlotKeySpec::UniquePerAssertion);
        oracle
            .policies
            .define(self.p_mixed, ResolutionPolicy::Strict);
        oracle.policies.set_kind_override(
            self.p_mixed,
            self.k_lww_attr,
            ResolutionPolicy::LastWriteWins,
        );
        oracle.policies.set_kind_override(
            self.p_mixed,
            self.k_coexist_attr,
            ResolutionPolicy::Coexist,
        );
        oracle.policies.set_kind_override(
            self.p_mixed,
            self.k_score,
            ResolutionPolicy::Lattice(LatticeOp::MaxInt),
        );
    }

    fn apply_to_engine(&self, engine: &mut AxiomEngine<MemVfs>) {
        engine.register_slot_key(
            self.k_contains,
            SlotKeySpec::roles([self.r_parent, self.r_child]),
        );
        engine.register_slot_key(self.k_event, SlotKeySpec::UniquePerAssertion);
        engine.define_policy(self.p_mixed, ResolutionPolicy::Strict);
        engine.set_kind_policy(
            self.p_mixed,
            self.k_lww_attr,
            ResolutionPolicy::LastWriteWins,
        );
        engine.set_kind_policy(self.p_mixed, self.k_coexist_attr, ResolutionPolicy::Coexist);
        engine.set_kind_policy(
            self.p_mixed,
            self.k_score,
            ResolutionPolicy::Lattice(LatticeOp::MaxInt),
        );
    }
}

/// Executes a single seeded deterministic simulation with fault injection and oracle checks.
pub fn run_simulation(config: SimConfig) -> Result<SimStats, String> {
    if config.entity_count == 0 {
        return Err("SimConfig.entity_count must be > 0".to_owned());
    }
    if config.max_frames == 0 {
        return Err("SimConfig.max_frames must be > 0".to_owned());
    }
    let mut rng = SimRng::new(config.seed);
    let mut stats = SimStats {
        seed: config.seed,
        ..SimStats::default()
    };
    let schema = SimSchema::new();
    let vfs = MemVfs::new();
    let db_id = Identity::from_label(&format!("db:sim:{}", config.seed));
    let mut engine_cfg = EngineConfig::new(db_id).with_node_id(1);
    if let Some(th) = config.auto_seal_threshold {
        engine_cfg = engine_cfg.with_auto_seal_threshold(th);
    }

    let mut engine = AxiomEngine::open(vfs.clone(), engine_cfg.clone())
        .map_err(|e| format!("seed {} initial open failed: {e}", config.seed))?;
    let mut oracle = MemoryFabric::new();
    schema.apply_to_oracle(&mut oracle);
    schema.apply_to_engine(&mut engine);

    let main = oracle.main_frame();
    oracle
        .set_frame_policy(main, schema.p_mixed)
        .map_err(|e| format!("seed {} oracle set_frame_policy failed: {e}", config.seed))?;
    engine
        .set_frame_policy(main, schema.p_mixed)
        .map_err(|e| format!("seed {} engine set_frame_policy failed: {e}", config.seed))?;

    let mut clock = HlcClock::new(1);
    let mut wall_ms = 100u64;
    let mut next_aid_num = 1u128;
    let mut o_to_e_aid: BTreeMap<AssertionId, AssertionId> = BTreeMap::new();
    let mut writable_frames = vec![main];
    let mut all_frames = vec![main];
    let mut pinned_frames = Vec::new();
    let entities: Vec<Identity> = (0..config.entity_count)
        .map(|i| Identity::from_label(&format!("ent:{i}")))
        .collect();
    let mut frame_seq = 1u64;

    for step in 0..config.steps {
        stats.steps_executed += 1;
        wall_ms += 1 + (rng.next_u64() % 5);
        let choice = rng.gen_range(100);

        if choice < 45 {
            // Create, update, or retract an attribute (across Strict, LWW, Coexist, Lattice).
            let fid = writable_frames[rng.gen_range(writable_frames.len())];
            let entity = entities[rng.gen_range(entities.len())];
            let kind = match rng.gen_range(4) {
                0 => schema.k_strict_attr,
                1 => schema.k_lww_attr,
                2 => schema.k_coexist_attr,
                _ => schema.k_score,
            };
            let existing_active = find_active_for_entity_kind(&oracle, fid, entity, kind)?;
            let is_retract = !existing_active.is_empty() && rng.gen_bool(1, 5);
            let op = if is_retract {
                AssertionOp::Retract
            } else {
                AssertionOp::Assert
            };
            let t_assert = clock.tick(wall_ms);
            let aid = AssertionId::from_u128(next_aid_num);
            next_aid_num += 1;

            let mut builder = Assertion::builder(aid, kind, op, t_assert, schema.actor)
                .bind(schema.r_subject, Atom::reference(entity));
            if !is_retract {
                let val = if kind == schema.k_score {
                    Atom::int64((rng.next_u64() % 1000) as i64)
                } else {
                    Atom::utf8(format!("s{}-v{}", config.seed, next_aid_num))
                };
                builder = builder.bind(schema.r_value, val);
            }
            if !existing_active.is_empty() {
                builder = builder.supersedes(existing_active.iter().copied());
                // Optionally attach a causal edge to one prior assertion.
                if rng.gen_bool(1, 2) {
                    builder = builder.cause(existing_active[0]);
                }
            }
            let valid_start = wall_ms as i64;
            let o_assertion = builder
                .valid_interval(
                    ValidInterval::from(valid_start)
                        .map_err(|e| format!("seed {} interval: {e}", config.seed))?,
                )
                .build()
                .map_err(|e| format!("seed {} build: {e}", config.seed))?;
            let e_assertion = map_assertion_parents(&o_assertion, &o_to_e_aid);

            // Optionally inject a sync fault + crash before committing.
            if rng.gen_bool(config.fault_rate_pct, 100) {
                vfs.fail_next_sync();
                let res = engine.append(fid, e_assertion);
                if matches!(
                    res,
                    Err(EngineError::Storage(StorageError::InjectedFault(_)))
                ) {
                    stats.injected_sync_faults += 1;
                    vfs.simulate_crash();
                    engine = AxiomEngine::open(vfs.clone(), engine_cfg.clone())
                        .map_err(|e| format!("seed {} crash reopen failed: {e}", config.seed))?;
                    schema.apply_to_engine(&mut engine);
                    engine
                        .set_frame_policy(main, schema.p_mixed)
                        .map_err(|e| format!("seed {} re-apply policy: {e}", config.seed))?;
                    for &wf in &writable_frames {
                        let _ = engine.set_frame_policy(wf, schema.p_mixed);
                    }
                    stats.crashes_recovered += 1;
                    continue;
                }
                return Err(format!(
                    "seed {} step {step}: expected InjectedFault, got {res:?}",
                    config.seed
                ));
            }

            let e_res = engine.append(fid, e_assertion);
            let o_res = oracle.append(fid, o_assertion);
            match (e_res, o_res) {
                (Ok(()), Ok(())) => {
                    if is_retract {
                        stats.retracts += 1;
                    } else if existing_active.is_empty() {
                        stats.appends += 1;
                    } else {
                        stats.updates += 1;
                    }
                }
                (Err(_), Err(_)) => {}
                (e, o) => {
                    return Err(format!(
                        "seed {} step {step}: append divergence engine={e:?} oracle={o:?}",
                        config.seed
                    ));
                }
            }
        } else if choice < 58 {
            // Hierarchy edge assertion (rel:contains).
            let fid = writable_frames[rng.gen_range(writable_frames.len())];
            let parent = entities[rng.gen_range(entities.len())];
            let child = entities[rng.gen_range(entities.len())];
            let t_assert = clock.tick(wall_ms);
            let aid = AssertionId::from_u128(next_aid_num);
            next_aid_num += 1;
            let a = Assertion::builder(
                aid,
                schema.k_contains,
                AssertionOp::Assert,
                t_assert,
                schema.actor,
            )
            .bind(schema.r_parent, Atom::reference(parent))
            .bind(schema.r_child, Atom::reference(child))
            .valid_interval(ValidInterval::from(wall_ms as i64).expect("valid"))
            .build()
            .map_err(|e| format!("seed {} edge build: {e}", config.seed))?;

            let e_res = engine.append(fid, a.clone());
            let o_res = oracle.append(fid, a);
            match (e_res, o_res) {
                (Ok(()), Ok(())) => stats.hierarchy_edges += 1,
                (Err(_), Err(_)) => {}
                (e, o) => {
                    return Err(format!(
                        "seed {} step {step}: edge divergence engine={e:?} oracle={o:?}",
                        config.seed
                    ));
                }
            }
        } else if choice < 68 {
            // Append-only event with causal link to a reachable assertion.
            let fid = writable_frames[rng.gen_range(writable_frames.len())];
            let actor_ent = entities[rng.gen_range(entities.len())];
            let target_ent = entities[rng.gen_range(entities.len())];
            let reachable: Vec<AssertionId> = oracle
                .reachable_ids(fid)
                .map_err(|e| format!("seed {} reach: {e}", config.seed))?
                .into_iter()
                .collect();
            let t_assert = clock.tick(wall_ms);
            let aid = AssertionId::from_u128(next_aid_num);
            next_aid_num += 1;
            let mut b = Assertion::builder(
                aid,
                schema.k_event,
                AssertionOp::Assert,
                t_assert,
                schema.actor,
            )
            .bind(schema.r_actor, Atom::reference(actor_ent))
            .bind(schema.r_target, Atom::reference(target_ent))
            .valid_interval(ValidInterval::from(wall_ms as i64).expect("valid"));
            if !reachable.is_empty() {
                b = b.cause(reachable[rng.gen_range(reachable.len())]);
            }
            let o_a = b
                .build()
                .map_err(|e| format!("seed {} event build: {e}", config.seed))?;
            let e_a = map_assertion_parents(&o_a, &o_to_e_aid);
            engine
                .append(fid, e_a)
                .map_err(|e| format!("seed {} engine event: {e}", config.seed))?;
            oracle
                .append(fid, o_a)
                .map_err(|e| format!("seed {} oracle event: {e}", config.seed))?;
            stats.events += 1;
        } else if choice < 77 && writable_frames.len() < config.max_frames {
            // Fork a new writable branch.
            let base = writable_frames[rng.gen_range(writable_frames.len())];
            let new_fid = FrameId::from_label(&format!("f:s{}:{}", config.seed, frame_seq));
            frame_seq += 1;
            engine
                .fork(base, new_fid)
                .map_err(|e| format!("seed {} engine fork: {e}", config.seed))?;
            oracle
                .fork(base, new_fid)
                .map_err(|e| format!("seed {} oracle fork: {e}", config.seed))?;
            writable_frames.push(new_fid);
            all_frames.push(new_fid);
            stats.forks += 1;
        } else if choice < 83 && pinned_frames.len() < 3 {
            // Pin a read-only historical frame at current valid time.
            let base = writable_frames[rng.gen_range(writable_frames.len())];
            let pin_fid = FrameId::from_label(&format!("p:s{}:{}", config.seed, frame_seq));
            frame_seq += 1;
            let valid_at = Some(wall_ms as i64);
            engine
                .pin(base, pin_fid, None, valid_at)
                .map_err(|e| format!("seed {} engine pin: {e}", config.seed))?;
            oracle
                .pin(base, pin_fid, None, valid_at)
                .map_err(|e| format!("seed {} oracle pin: {e}", config.seed))?;
            pinned_frames.push(pin_fid);
            all_frames.push(pin_fid);
            stats.pins += 1;
        } else if choice < 93 && writable_frames.len() >= 2 {
            // Merge two distinct writable frames.
            let t_idx = rng.gen_range(writable_frames.len());
            let mut s_idx = rng.gen_range(writable_frames.len());
            if s_idx == t_idx {
                s_idx = (s_idx + 1) % writable_frames.len();
            }
            let target = writable_frames[t_idx];
            let source = writable_frames[s_idx];
            let e_res = engine.merge(target, source, schema.actor);
            let o_res = oracle.merge(target, source, schema.actor, &mut clock);
            match (e_res, o_res) {
                (Ok(e_rep), Ok(o_rep)) => {
                    if e_rep.resolution_assertions.len() != o_rep.resolution_assertions.len() {
                        return Err(format!(
                            "seed {} step {step}: merge resolution count mismatch engine={} oracle={}",
                            config.seed,
                            e_rep.resolution_assertions.len(),
                            o_rep.resolution_assertions.len()
                        ));
                    }
                    for (o_id, e_id) in o_rep
                        .resolution_assertions
                        .into_iter()
                        .zip(e_rep.resolution_assertions)
                    {
                        if o_id != e_id {
                            return Err(format!(
                                "seed {} step {step}: content-addressed merge ID mismatch engine={e_id} oracle={o_id}",
                                config.seed
                            ));
                        }
                        o_to_e_aid.insert(o_id, e_id);
                    }
                    stats.merges_ok += 1;
                }
                (
                    Err(EngineError::Core(axiom_core::AxiomError::StrictSlotConflict { .. })),
                    Err(axiom_core::AxiomError::StrictSlotConflict { .. }),
                ) => stats.merges_strict_rejected += 1,
                (e, o) => {
                    return Err(format!(
                        "seed {} step {step}: merge divergence engine={e:?} oracle={o:?}",
                        config.seed
                    ));
                }
            }
        } else if choice < 97 {
            // Explicit seal_segment.
            if engine
                .seal_segment()
                .map_err(|e| format!("seed {} seal: {e}", config.seed))?
                .is_some()
            {
                stats.seals += 1;
            }
        } else if rng.gen_bool(config.torn_tail_rate_pct, 100) && vfs.exists(WAL_FILENAME) {
            // Inject torn partial garbage bytes at the WAL tail and reopen cleanly.
            let garbage_len = 1 + rng.gen_range(16);
            let garbage: Vec<u8> = (0..garbage_len).map(|_| rng.next_u64() as u8).collect();
            vfs.append(WAL_FILENAME, &garbage)
                .map_err(|e| format!("seed {} torn append: {e}", config.seed))?;
            vfs.sync_file(WAL_FILENAME)
                .map_err(|e| format!("seed {} torn sync: {e}", config.seed))?;
            vfs.sync_dir()
                .map_err(|e| format!("seed {} torn sync_dir: {e}", config.seed))?;

            engine = AxiomEngine::open(vfs.clone(), engine_cfg.clone())
                .map_err(|e| format!("seed {} torn reopen failed: {e}", config.seed))?;
            schema.apply_to_engine(&mut engine);
            for &wf in &writable_frames {
                let _ = engine.set_frame_policy(wf, schema.p_mixed);
            }
            for &pf in &pinned_frames {
                let _ = engine.set_frame_policy(pf, schema.p_mixed);
            }
            stats.torn_tails_recovered += 1;
        }

        // Periodic full Axiom + Oracle check.
        if step % 15 == 0 {
            verify_lockstep(&engine, &oracle, &all_frames, &entities, config.seed, step)?;
            stats.oracle_checks += 1;
        }
    }

    // Final crash-free reopen + full audit.
    let _ = engine.seal_segment();
    drop(engine);
    let mut final_engine = AxiomEngine::open(vfs, engine_cfg)
        .map_err(|e| format!("seed {} final reopen failed: {e}", config.seed))?;
    schema.apply_to_engine(&mut final_engine);
    for &wf in &writable_frames {
        let _ = final_engine.set_frame_policy(wf, schema.p_mixed);
    }
    for &pf in &pinned_frames {
        let _ = final_engine.set_frame_policy(pf, schema.p_mixed);
    }
    verify_lockstep(
        &final_engine,
        &oracle,
        &all_frames,
        &entities,
        config.seed,
        config.steps,
    )?;
    stats.oracle_checks += 1;
    Ok(stats)
}

fn map_assertion_parents(
    assertion: &Assertion,
    o_to_e_aid: &BTreeMap<AssertionId, AssertionId>,
) -> Assertion {
    let mut mapped = assertion.clone();
    mapped.supersedes = assertion
        .supersedes
        .iter()
        .map(|id| *o_to_e_aid.get(id).unwrap_or(id))
        .collect();
    mapped.causes = assertion
        .causes
        .iter()
        .map(|id| *o_to_e_aid.get(id).unwrap_or(id))
        .collect();
    mapped
}

fn find_active_for_entity_kind(
    oracle: &MemoryFabric,
    fid: FrameId,
    entity: Identity,
    kind: KindId,
) -> Result<Vec<AssertionId>, String> {
    let active = oracle
        .active_assertions(fid)
        .map_err(|e| format!("oracle active_assertions failed: {e}"))?;
    Ok(active
        .into_iter()
        .filter(|a| a.kind == kind && a.references_identity(entity))
        .map(|a| a.aid)
        .collect())
}

fn verify_lockstep(
    engine: &AxiomEngine<MemVfs>,
    oracle: &MemoryFabric,
    frames: &[FrameId],
    entities: &[Identity],
    seed: u64,
    step: usize,
) -> Result<(), String> {
    if let Err(errs) = engine.verify_all_axioms() {
        return Err(format!(
            "seed {seed} step {step}: engine axiom violations: {errs:?}"
        ));
    }
    if let Err(errs) = oracle.verify_all_axioms() {
        return Err(format!(
            "seed {seed} step {step}: oracle axiom violations: {errs:?}"
        ));
    }
    for &fid in frames {
        for &entity in entities {
            let e_doc = engine
                .project_document(fid, entity)
                .map_err(|e| format!("seed {seed} step {step}: engine project_document: {e}"))?;
            let o_doc = oracle
                .project_document(fid, entity)
                .map_err(|e| format!("seed {seed} step {step}: oracle project_document: {e}"))?;
            if e_doc.fields != o_doc.fields {
                return Err(format!(
                    "seed {seed} step {step} frame {fid} entity {entity}: document projection mismatch\nengine={:?}\noracle={:?}",
                    e_doc.fields, o_doc.fields
                ));
            }
        }
    }
    Ok(())
}
