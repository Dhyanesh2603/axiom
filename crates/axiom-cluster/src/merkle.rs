//! Order-independent 32-bucket 128-bit Merkle-DAG digest over a `Frame`'s causal closure.

use axiom_core::{Assertion, AssertionId, FrameId};
use axiom_engine::{AxiomEngine, EngineError};
use axiom_storage::Vfs;

/// Fixed bucket count (32 × 16B = 512 bytes on the wire for full frontier anti-entropy).
pub const MERKLE_BUCKETS: usize = 32;

/// Compact 512-byte causal-closure fingerprint identifying diverging buckets in O(1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CausalMerkleDigest {
    pub buckets: [u128; MERKLE_BUCKETS],
    pub root_digest: u128,
    pub assertion_count: usize,
}

impl CausalMerkleDigest {
    /// Computes the order-independent bucketed digest of every assertion reachable in `fid`.
    pub fn from_frame<V: Vfs>(engine: &AxiomEngine<V>, fid: FrameId) -> Result<Self, EngineError> {
        let (closure, _) = engine.frame_bitmaps(fid)?;
        let mut buckets = [0u128; MERKLE_BUCKETS];
        let mut count = 0usize;
        for seq in closure.iter() {
            if let Some(aid) = engine.index().causal.aid_of(seq) {
                let b = bucket_of(aid);
                buckets[b] = buckets[b].wrapping_add(mix_u128(aid.as_identity().as_u128()));
                count += 1;
            }
        }
        let mut root_digest = 0u128;
        for (i, &val) in buckets.iter().enumerate() {
            root_digest ^= mix_u128(val.wrapping_add(i as u128));
        }
        Ok(Self {
            buckets,
            root_digest,
            assertion_count: count,
        })
    }

    /// Returns the bucket indices whose digests differ between `self` and `other`.
    pub fn diff_buckets(&self, other: &Self) -> Vec<usize> {
        (0..MERKLE_BUCKETS)
            .filter(|&i| self.buckets[i] != other.buckets[i])
            .collect()
    }
}

/// Returns the deterministic bucket index `[0, MERKLE_BUCKETS)` for an `AssertionId`.
#[inline]
pub fn bucket_of(aid: AssertionId) -> usize {
    (aid.as_identity().as_u128() as usize) & (MERKLE_BUCKETS - 1)
}

/// Collects all `AssertionId`s in `fid`'s causal closure falling into `buckets`.
pub fn ids_in_buckets<V: Vfs>(
    engine: &AxiomEngine<V>,
    fid: FrameId,
    buckets: &[usize],
) -> Result<Vec<AssertionId>, EngineError> {
    let mut mask = 0u32;
    for &b in buckets {
        mask |= 1u32 << (b & 31);
    }
    let (closure, _) = engine.frame_bitmaps(fid)?;
    let mut out = Vec::new();
    for seq in closure.iter() {
        if let Some(aid) = engine.index().causal.aid_of(seq)
            && (mask & (1u32 << bucket_of(aid))) != 0
        {
            out.push(aid);
        }
    }
    Ok(out)
}

/// Exports `aids` sorted topologically by `(t_assert, aid)` so causal parents precede children.
pub fn export_assertions_topological<V: Vfs>(
    engine: &AxiomEngine<V>,
    aids: &[AssertionId],
) -> Vec<Assertion> {
    let mut out: Vec<Assertion> = aids
        .iter()
        .filter_map(|aid| engine.get_assertion(*aid).cloned())
        .collect();
    out.sort_by_key(|a| (a.t_assert, a.aid));
    out
}

#[inline]
fn mix_u128(mut x: u128) -> u128 {
    x = x.wrapping_mul(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c834);
    x ^= x >> 64;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9_a24b_4b9a_d17e_3d51);
    x ^ (x >> 64)
}
