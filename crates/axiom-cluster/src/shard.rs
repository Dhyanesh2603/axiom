//! Identity-aware Jump Consistent Hash `ShardRouter` (Lamping & Veach 2014).

use axiom_core::{Assertion, Identity, RoleId};

/// Logical shard identifier `[0, shard_count)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShardId(pub u32);

/// Zero-memory, deterministic consistent-hash router partitioning Identities across shards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShardRouter {
    shard_count: u32,
}

impl ShardRouter {
    pub fn new(shard_count: u32) -> Self {
        Self {
            shard_count: shard_count.max(1),
        }
    }

    pub const fn shard_count(&self) -> u32 {
        self.shard_count
    }

    /// Maps an [`Identity`] deterministically to a [`ShardId`] using Jump Consistent Hash.
    pub fn shard_for_identity(&self, id: Identity) -> ShardId {
        let raw = id.as_u128();
        let key = (raw as u64) ^ ((raw >> 64) as u64);
        ShardId(jump_consistent_hash(key, self.shard_count))
    }

    /// Routes an [`Assertion`] by its `subject_role` reference, falling back to the first
    /// `Ref` binding or finally `assertion.aid`.
    pub fn shard_for_assertion(&self, assertion: &Assertion, subject_role: RoleId) -> ShardId {
        let anchor = assertion
            .bindings
            .get(&subject_role)
            .and_then(|a| a.as_ref_id())
            .or_else(|| assertion.bindings.values().find_map(|a| a.as_ref_id()))
            .unwrap_or_else(|| assertion.aid.as_identity());
        self.shard_for_identity(anchor)
    }
}

/// Pure-Rust Jump Consistent Hash: O(ln N), uniform balance, minimal remapping on resize.
fn jump_consistent_hash(mut key: u64, num_buckets: u32) -> u32 {
    let mut b: i64 = -1;
    let mut j: i64 = 0;
    while j < num_buckets as i64 {
        b = j;
        key = key.wrapping_mul(2_862_933_555_777_941_757).wrapping_add(1);
        let denom = ((key >> 33) + 1) as f64;
        j = ((b + 1) as f64 * ((1u64 << 31) as f64 / denom)) as i64;
    }
    b.max(0) as u32
}
