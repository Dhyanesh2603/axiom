//! Causal replica node, Merkle-DAG anti-entropy synchronization via LCA ephemeral
//! merge frames, and Jepsen-style [`ClusterMesh`] partition/heal simulation.

use std::collections::BTreeSet;

use axiom_core::{AssertionId, CausalFrontier, FrameId, Identity, PolicyId, ResolutionPolicy};
use axiom_engine::{AxiomEngine, EngineError};
use axiom_storage::{MemVfs, Vfs};

use crate::merkle::{CausalMerkleDigest, export_assertions_topological, ids_in_buckets};

/// Summary returned by [`sync_frames`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncReport {
    pub differing_buckets: usize,
    pub transferred_assertions: usize,
    pub resolutions_created: usize,
}

/// Independent Axiom storage replica participating in causal anti-entropy replication.
pub struct ReplicaNode<V: Vfs> {
    pub node_id: u32,
    pub replica_actor: Identity,
    pub engine: AxiomEngine<V>,
    sync_seq: u64,
}

impl<V: Vfs> ReplicaNode<V> {
    pub fn new(node_id: u32, engine: AxiomEngine<V>) -> Self {
        let replica_actor = Identity::from_label(&format!("axiom:replica:{node_id}"));
        Self {
            node_id,
            replica_actor,
            engine,
            sync_seq: 0,
        }
    }
}

/// Pulls only missing assertions from `src` into `dst` for `frame_id`:
/// 1. Exchange 512-byte 32-bucket [`CausalMerkleDigest`]s to pinpoint differing buckets.
/// 2. Compute exact missing `AssertionId`s in topological `(t_assert, aid)` order.
/// 3. Stage missing assertions on an ephemeral frame cut at `dst ∩ src` (`fork_at_cut`).
/// 4. Merge into `dst`'s `frame_id` using Axiom's three-way causal merge engine.
/// 5. Drop the ephemeral staging frame cleanly.
pub fn sync_frames<V1: Vfs, V2: Vfs>(
    dst: &mut ReplicaNode<V1>,
    src: &ReplicaNode<V2>,
    frame_id: FrameId,
) -> Result<SyncReport, EngineError> {
    let dst_digest = CausalMerkleDigest::from_frame(&dst.engine, frame_id)?;
    let src_digest = CausalMerkleDigest::from_frame(&src.engine, frame_id)?;
    let diff_buckets = dst_digest.diff_buckets(&src_digest);
    if diff_buckets.is_empty() {
        return Ok(SyncReport::default());
    }

    let (dst_closure, _) = dst.engine.frame_bitmaps(frame_id)?;
    let dst_ids: BTreeSet<AssertionId> = dst_closure
        .iter()
        .filter_map(|seq| dst.engine.index().causal.aid_of(seq))
        .collect();
    let (src_closure, _) = src.engine.frame_bitmaps(frame_id)?;
    let src_ids: BTreeSet<AssertionId> = src_closure
        .iter()
        .filter_map(|seq| src.engine.index().causal.aid_of(seq))
        .collect();

    let candidate_ids = ids_in_buckets(&src.engine, frame_id, &diff_buckets)?;
    let missing_ids: Vec<AssertionId> = candidate_ids
        .into_iter()
        .filter(|aid| !dst_ids.contains(aid))
        .collect();
    if missing_ids.is_empty() {
        return Ok(SyncReport {
            differing_buckets: diff_buckets.len(),
            transferred_assertions: 0,
            resolutions_created: 0,
        });
    }

    let mut genuinely_new_ids: Vec<AssertionId> = Vec::new();
    let mut already_local_ids: Vec<AssertionId> = Vec::new();
    for aid in missing_ids {
        if dst.engine.get_assertion(aid).is_some() {
            already_local_ids.push(aid);
        } else {
            genuinely_new_ids.push(aid);
        }
    }

    let to_import = export_assertions_topological(&src.engine, &genuinely_new_ids);
    let transferred_assertions = to_import.len();

    let mut lca_set: BTreeSet<AssertionId> = dst_ids.intersection(&src_ids).copied().collect();
    lca_set.extend(already_local_ids);
    let lca_tips: CausalFrontier = dst.engine.index().causal.frontier_of(&lca_set);

    let sync_fid = loop {
        dst.sync_seq = dst.sync_seq.wrapping_add(1);
        let candidate = FrameId::from_label(&format!(
            "frame:sync:{}:{}:{}",
            dst.node_id, src.node_id, dst.sync_seq
        ));
        if dst.engine.get_frame(candidate).is_none() {
            break candidate;
        }
    };
    let staging_policy = PolicyId::from_label("policy:cluster-staging-coexist");
    dst.engine
        .define_policy(staging_policy, ResolutionPolicy::Coexist);
    dst.engine.fork_at_cut(sync_fid, lca_tips, staging_policy)?;
    if !to_import.is_empty()
        && let Err(e) = dst.engine.append_batch(sync_fid, &to_import)
    {
        let _ = dst.engine.drop_frame(sync_fid);
        return Err(e);
    }
    let merge_report = match dst.engine.merge(frame_id, sync_fid, dst.replica_actor) {
        Ok(report) => report,
        Err(e) => {
            let _ = dst.engine.drop_frame(sync_fid);
            return Err(e);
        }
    };
    dst.engine.drop_frame(sync_fid)?;

    Ok(SyncReport {
        differing_buckets: diff_buckets.len(),
        transferred_assertions,
        resolutions_created: merge_report.resolution_assertions.len(),
    })
}

/// In-memory multi-replica test harness supporting network partitions and healing.
pub struct ClusterMesh {
    pub nodes: Vec<ReplicaNode<MemVfs>>,
    partitioned: BTreeSet<(usize, usize)>,
}

impl ClusterMesh {
    pub fn new(nodes: Vec<ReplicaNode<MemVfs>>) -> Self {
        Self {
            nodes,
            partitioned: BTreeSet::new(),
        }
    }

    /// Blocks synchronization symmetrically between replicas `a` and `b`.
    pub fn partition(&mut self, a: usize, b: usize) {
        let pair = if a < b { (a, b) } else { (b, a) };
        self.partitioned.insert(pair);
    }

    /// Removes all network partitions.
    pub fn heal_all(&mut self) {
        self.partitioned.clear();
    }

    pub fn can_communicate(&self, a: usize, b: usize) -> bool {
        let pair = if a < b { (a, b) } else { (b, a) };
        a != b && !self.partitioned.contains(&pair)
    }

    /// Runs bidirectional Merkle anti-entropy sync across every connected replica pair,
    /// repeating until convergence (no assertions transferred and no resolutions created).
    pub fn sync_all(&mut self, frame_id: FrameId) -> Result<SyncReport, EngineError> {
        let n = self.nodes.len();
        let max_passes = n.saturating_mul(2).max(2);
        let mut total = SyncReport::default();
        for _pass in 0..max_passes {
            let mut changed = false;
            for i in 0..n {
                for j in 0..n {
                    if !self.can_communicate(i, j) {
                        continue;
                    }
                    let report = if i < j {
                        let (left, right) = self.nodes.split_at_mut(j);
                        sync_frames(&mut left[i], &right[0], frame_id)?
                    } else {
                        let (left, right) = self.nodes.split_at_mut(i);
                        sync_frames(&mut right[0], &left[j], frame_id)?
                    };
                    if report.transferred_assertions > 0 || report.resolutions_created > 0 {
                        changed = true;
                    }
                    total.differing_buckets += report.differing_buckets;
                    total.transferred_assertions += report.transferred_assertions;
                    total.resolutions_created += report.resolutions_created;
                }
            }
            if !changed {
                break;
            }
        }
        Ok(total)
    }
}
