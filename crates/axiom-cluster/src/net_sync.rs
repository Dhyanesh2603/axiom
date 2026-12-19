//! Live TCP Merkle-DAG anti-entropy replication and Jump-Hash `ShardedClusterClient`.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};

use axiom_core::{Assertion, AssertionId, FrameId, Identity, PolicyId, ResolutionPolicy};
use axiom_engine::AxiomEngine;
use axiom_net::{AxiomClient, NetError};
use axiom_storage::Vfs;

use crate::merkle::CausalMerkleDigest;
use crate::replica::SyncReport;
use crate::shard::ShardRouter;

static TCP_SYNC_SEQ: AtomicU64 = AtomicU64::new(1);

/// Synchronizes `frame_id` into `local` by pulling only differing Merkle buckets from a
/// live remote `AxiomServer` over TCP (`AXNP` v1) and merging via an ephemeral LCA frame.
pub fn sync_frame_over_tcp<V: Vfs>(
    local: &mut AxiomEngine<V>,
    remote_addr: SocketAddr,
    frame_id: FrameId,
) -> Result<SyncReport, String> {
    let mut client =
        AxiomClient::connect(remote_addr).map_err(|e| format!("connect {remote_addr}: {e}"))?;
    let local_digest = CausalMerkleDigest::from_frame(local, frame_id)
        .map_err(|e| format!("local digest: {e}"))?;
    let (remote_buckets, _) = client
        .get_merkle_digest(frame_id)
        .map_err(|e| format!("remote digest: {e}"))?;

    let mut bucket_mask = 0u32;
    let mut differing_buckets = 0usize;
    for (i, (&lb, &rb)) in local_digest
        .buckets
        .iter()
        .zip(remote_buckets.iter())
        .enumerate()
    {
        if lb != rb {
            bucket_mask |= 1u32 << i;
            differing_buckets += 1;
        }
    }
    if bucket_mask == 0 {
        return Ok(SyncReport::default());
    }

    let (local_closure, _) = local
        .frame_bitmaps(frame_id)
        .map_err(|e| format!("local bitmaps: {e}"))?;
    let local_ids: BTreeSet<AssertionId> = local_closure
        .iter()
        .filter_map(|seq| local.index().causal.aid_of(seq))
        .collect();

    let fetched = client
        .fetch_bucket_assertions(frame_id, bucket_mask)
        .map_err(|e| format!("fetch buckets: {e}"))?;
    let mut missing: Vec<Assertion> = fetched
        .into_iter()
        .filter(|a| !local_ids.contains(&a.aid))
        .collect();
    if missing.is_empty() {
        return Ok(SyncReport {
            differing_buckets,
            transferred_assertions: 0,
            resolutions_created: 0,
        });
    }
    missing.sort_by_key(|a| (a.t_assert, a.aid));
    let transferred_assertions = missing.len();

    // Build exact local ancestor cut needed by the imported batch without shipping all remote IDs.
    let mut lca_seeds = BTreeSet::new();
    for a in &missing {
        for &p in a.supersedes.iter().chain(a.causes.iter()) {
            if local_ids.contains(&p) {
                lca_seeds.insert(p);
            }
        }
    }
    let lca_frontier = local.index().causal.frontier_of(&lca_seeds);

    let seq = TCP_SYNC_SEQ.fetch_add(1, Ordering::Relaxed);
    let sync_fid = FrameId::from_label(&format!("frame:tcp-sync:{seq}"));
    let staging_policy = PolicyId::from_label("policy:cluster-staging-coexist");
    local.define_policy(staging_policy, ResolutionPolicy::Coexist);
    local
        .fork_at_cut(sync_fid, lca_frontier, staging_policy)
        .map_err(|e| format!("fork_at_cut: {e}"))?;
    local
        .append_batch(sync_fid, &missing)
        .map_err(|e| format!("stage append_batch: {e}"))?;
    let actor = Identity::from_label("axiom:tcp-sync");
    let merge_report = local
        .merge(frame_id, sync_fid, actor)
        .map_err(|e| format!("merge synced frame: {e}"))?;
    local
        .drop_frame(sync_fid)
        .map_err(|e| format!("drop staging frame: {e}"))?;

    Ok(SyncReport {
        differing_buckets,
        transferred_assertions,
        resolutions_created: merge_report.resolution_assertions.len(),
    })
}

/// Identity-aware client routing writes via Jump Consistent Hashing across live `AxiomServer` shards.
#[derive(Debug, Clone)]
pub struct ShardedClusterClient {
    router: ShardRouter,
    shard_addrs: Vec<SocketAddr>,
}

impl ShardedClusterClient {
    pub fn new(shard_addrs: Vec<SocketAddr>) -> Self {
        assert!(
            !shard_addrs.is_empty(),
            "ShardedClusterClient requires at least one shard address"
        );
        let router = ShardRouter::new(shard_addrs.len() as u32);
        Self {
            router,
            shard_addrs,
        }
    }

    pub fn shard_count(&self) -> usize {
        self.shard_addrs.len()
    }

    pub fn shard_addr_for(&self, id: Identity) -> SocketAddr {
        let shard = self.router.shard_for_identity(id);
        self.shard_addrs[shard.0 as usize]
    }

    pub fn append_for_identity(
        &self,
        id: Identity,
        frame: FrameId,
        assertions: &[Assertion],
    ) -> Result<(), NetError> {
        let addr = self.shard_addr_for(id);
        let mut client = AxiomClient::connect(addr)?;
        client.append_batch(frame, assertions)
    }

    pub fn query_all_shards(&self, aql: &str) -> Result<Vec<String>, NetError> {
        let mut results = Vec::with_capacity(self.shard_addrs.len());
        for &addr in &self.shard_addrs {
            let mut client = AxiomClient::connect(addr)?;
            results.push(client.query_aql(aql)?);
        }
        Ok(results)
    }
}
