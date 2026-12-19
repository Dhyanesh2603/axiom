//! Dense `SeqId(u32)` and copy-on-write chunked `CausalBitmap` (4,096 bits / 512B per chunk).

use std::collections::BTreeMap;
use std::sync::Arc;

/// Dense monotonic integer assigned to each indexed `AssertionId` inside `CausalDagIndex`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeqId(pub u32);

const WORDS_PER_CHUNK: usize = 64;
const BITS_PER_CHUNK: u32 = (WORDS_PER_CHUNK * 64) as u32; // 4,096 bits = 512 bytes

/// Structural-sharing, copy-on-write bitmap over dense [`SeqId`] values.
///
/// Cloning a `CausalBitmap` only bumps `Arc` refcounts on 512-byte chunks, allowing
/// thousands of forked `Frame`s to share unchanged causal history with near-zero memory.
#[derive(Debug, Clone, Default)]
pub struct CausalBitmap {
    chunks: BTreeMap<u32, Arc<[u64; WORDS_PER_CHUNK]>>,
}

impl PartialEq for CausalBitmap {
    fn eq(&self, other: &Self) -> bool {
        let mut a = self
            .chunks
            .iter()
            .filter(|(_, c)| c.iter().any(|&w| w != 0));
        let mut b = other
            .chunks
            .iter()
            .filter(|(_, c)| c.iter().any(|&w| w != 0));
        loop {
            match (a.next(), b.next()) {
                (Some((ka, va)), Some((kb, vb))) => {
                    if ka != kb || va != vb {
                        return false;
                    }
                }
                (None, None) => return true,
                _ => return false,
            }
        }
    }
}

impl Eq for CausalBitmap {}

impl CausalBitmap {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    #[inline]
    pub fn contains(&self, seq: SeqId) -> bool {
        let chunk_idx = seq.0 / BITS_PER_CHUNK;
        let bit_idx = (seq.0 % BITS_PER_CHUNK) as usize;
        let Some(chunk) = self.chunks.get(&chunk_idx) else {
            return false;
        };
        (chunk[bit_idx / 64] & (1u64 << (bit_idx % 64))) != 0
    }

    /// Sets `seq` in the bitmap, cloning only its single 512B chunk if shared.
    /// Returns `true` if the bit transitioned from `0` to `1`.
    pub fn insert(&mut self, seq: SeqId) -> bool {
        let chunk_idx = seq.0 / BITS_PER_CHUNK;
        let bit_idx = (seq.0 % BITS_PER_CHUNK) as usize;
        let word_idx = bit_idx / 64;
        let mask = 1u64 << (bit_idx % 64);

        let chunk = self
            .chunks
            .entry(chunk_idx)
            .or_insert_with(|| Arc::new([0u64; WORDS_PER_CHUNK]));
        if (chunk[word_idx] & mask) != 0 {
            return false;
        }
        Arc::make_mut(chunk)[word_idx] |= mask;
        true
    }

    /// Unions all bits of `other` into `self` word-by-word (sharing unmodified chunks).
    pub fn union_with(&mut self, other: &Self) {
        for (&chunk_idx, other_chunk) in &other.chunks {
            match self.chunks.get_mut(&chunk_idx) {
                None => {
                    self.chunks.insert(chunk_idx, Arc::clone(other_chunk));
                }
                Some(self_chunk) => {
                    if Arc::ptr_eq(self_chunk, other_chunk) || **self_chunk == **other_chunk {
                        continue;
                    }
                    let dst = Arc::make_mut(self_chunk);
                    for (d, s) in dst.iter_mut().zip(other_chunk.iter()) {
                        *d |= *s;
                    }
                }
            }
        }
    }

    /// Returns the total number of set bits.
    pub fn len(&self) -> usize {
        self.chunks
            .values()
            .flat_map(|c| c.iter())
            .map(|w| w.count_ones() as usize)
            .sum()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.chunks.values().all(|c| c.iter().all(|&w| w == 0))
    }

    /// Iterates over every set `SeqId` in strictly ascending order.
    pub fn iter(&self) -> impl Iterator<Item = SeqId> + '_ {
        self.chunks.iter().flat_map(|(&chunk_idx, chunk)| {
            let base = chunk_idx * BITS_PER_CHUNK;
            chunk
                .iter()
                .enumerate()
                .flat_map(move |(w_idx, &word)| WordBitIter {
                    base: base + (w_idx as u32) * 64,
                    word,
                })
        })
    }

    /// Iterates over all `SeqId`s set in `self` but NOT in `other` (`self \ other`),
    /// skipping pointer-identical `Arc` chunks in **O(1)**!
    pub fn difference_iter<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = SeqId> + 'a {
        self.chunks
            .iter()
            .flat_map(move |(&chunk_idx, self_chunk)| {
                let other_chunk = other.chunks.get(&chunk_idx);
                let skip = other_chunk.is_some_and(|oc| Arc::ptr_eq(self_chunk, oc));
                let base = chunk_idx * BITS_PER_CHUNK;
                let words = if skip { 0..0 } else { 0..WORDS_PER_CHUNK };
                words.flat_map(move |w_idx| {
                    let s_word = self_chunk[w_idx];
                    let o_word = other_chunk.map_or(0, |oc| oc[w_idx]);
                    WordBitIter {
                        base: base + (w_idx as u32) * 64,
                        word: s_word & !o_word,
                    }
                })
            })
    }

    /// Iterates over all `SeqId`s set in BOTH `self` and `other` (`self ∩ other`).
    pub fn intersection_iter<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = SeqId> + 'a {
        self.chunks
            .iter()
            .filter_map(move |(&chunk_idx, self_chunk)| {
                other
                    .chunks
                    .get(&chunk_idx)
                    .map(|oc| (chunk_idx, self_chunk, oc))
            })
            .flat_map(|(chunk_idx, self_chunk, other_chunk)| {
                let base = chunk_idx * BITS_PER_CHUNK;
                (0..WORDS_PER_CHUNK).flat_map(move |w_idx| WordBitIter {
                    base: base + (w_idx as u32) * 64,
                    word: self_chunk[w_idx] & other_chunk[w_idx],
                })
            })
    }
}

struct WordBitIter {
    base: u32,
    word: u64,
}

impl Iterator for WordBitIter {
    type Item = SeqId;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.word == 0 {
            return None;
        }
        let tz = self.word.trailing_zeros();
        self.word &= self.word - 1;
        Some(SeqId(self.base + tz))
    }
}
