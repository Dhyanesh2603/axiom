//! Distributed causal replication, Merkle-DAG anti-entropy sync, Jump Consistent Hash
//! sharding, and Jepsen-style partition/heal simulation for **Axiom**.

#![forbid(unsafe_code)]

pub mod merkle;
pub mod replica;
pub mod shard;

pub use merkle::{
    CausalMerkleDigest, MERKLE_BUCKETS, bucket_of, export_assertions_topological, ids_in_buckets,
};
pub use replica::{ClusterMesh, ReplicaNode, SyncReport, sync_frames};
pub use shard::{ShardId, ShardRouter};
