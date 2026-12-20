use std::fmt;

use crate::error::AxiomError;

/// Hybrid Logical Clock (HLC) timestamp providing a strictly monotonic total order
/// across assertion commits.
///
/// Field declaration order defines the canonical lexicographical ordering:
/// `(physical_ms, logical, node_id)`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct HlcTimestamp {
    pub physical_ms: u64,
    pub logical: u32,
    pub node_id: u32,
}

impl HlcTimestamp {
    #[inline]
    pub const fn new(physical_ms: u64, logical: u32, node_id: u32) -> Self {
        Self {
            physical_ms,
            logical,
            node_id,
        }
    }

    #[inline]
    pub const fn zero(node_id: u32) -> Self {
        Self::new(0, 0, node_id)
    }

    /// Encodes the timestamp in canonical 16-byte little-endian format.
    pub fn to_le_bytes(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..8].copy_from_slice(&self.physical_ms.to_le_bytes());
        out[8..12].copy_from_slice(&self.logical.to_le_bytes());
        out[12..16].copy_from_slice(&self.node_id.to_le_bytes());
        out
    }

    /// Decodes a timestamp from canonical 16-byte little-endian format.
    pub fn from_le_bytes(bytes: [u8; 16]) -> Self {
        let physical_ms = u64::from_le_bytes(bytes[0..8].try_into().expect("8 bytes"));
        let logical = u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes"));
        let node_id = u32::from_le_bytes(bytes[12..16].try_into().expect("4 bytes"));
        Self {
            physical_ms,
            logical,
            node_id,
        }
    }
}

impl fmt::Display for HlcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}@{}", self.physical_ms, self.logical, self.node_id)
    }
}

impl fmt::Debug for HlcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Hlc({self})")
    }
}

/// Deterministic HLC generator for a single node.
#[derive(Debug, Clone)]
pub struct HlcClock {
    last: HlcTimestamp,
    node_id: u32,
}

impl HlcClock {
    pub const fn new(node_id: u32) -> Self {
        Self {
            last: HlcTimestamp::zero(node_id),
            node_id,
        }
    }

    pub const fn current(&self) -> HlcTimestamp {
        self.last
    }

    /// Advances the clock strictly beyond the previous timestamp given a wall-clock reading.
    ///
    /// Rolls over `logical == u32::MAX` into `physical_ms + 1` (saturating at `(u64::MAX, u32::MAX)`
    /// rather than panicking on untrusted boundary timestamps).
    pub fn tick(&mut self, wall_ms: u64) -> HlcTimestamp {
        let next = if wall_ms > self.last.physical_ms {
            HlcTimestamp::new(wall_ms, 0, self.node_id)
        } else if let Some(log) = self.last.logical.checked_add(1) {
            HlcTimestamp::new(self.last.physical_ms, log, self.node_id)
        } else if let Some(phys) = self.last.physical_ms.checked_add(1) {
            HlcTimestamp::new(phys, 0, self.node_id)
        } else {
            HlcTimestamp::new(u64::MAX, u32::MAX, self.node_id)
        };
        self.last = next;
        next
    }

    /// Merges a remote timestamp with the local wall-clock reading and advances strictly past both.
    ///
    /// Rolls over `logical == u32::MAX` into `physical_ms + 1` (saturating at `(u64::MAX, u32::MAX)`
    /// instead of panicking on malformed peer or recovered WAL timestamps).
    pub fn observe(&mut self, remote: HlcTimestamp, wall_ms: u64) -> HlcTimestamp {
        let max_phys = self.last.physical_ms.max(remote.physical_ms).max(wall_ms);
        let base_logical = if max_phys == self.last.physical_ms && max_phys == remote.physical_ms {
            Some(self.last.logical.max(remote.logical))
        } else if max_phys == self.last.physical_ms {
            Some(self.last.logical)
        } else if max_phys == remote.physical_ms {
            Some(remote.logical)
        } else {
            None
        };

        let next = match base_logical {
            None => HlcTimestamp::new(max_phys, 0, self.node_id),
            Some(log) => {
                if let Some(next_log) = log.checked_add(1) {
                    HlcTimestamp::new(max_phys, next_log, self.node_id)
                } else if let Some(next_phys) = max_phys.checked_add(1) {
                    HlcTimestamp::new(next_phys, 0, self.node_id)
                } else {
                    HlcTimestamp::new(u64::MAX, u32::MAX, self.node_id)
                }
            }
        };
        self.last = next;
        next
    }
}

/// Half-open domain validity interval `[start, end)`.
///
/// Enforces Axiom 7: `start < end` at construction time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValidInterval {
    start: i64,
    end: i64,
}

impl ValidInterval {
    /// Sentinel representing an open upper bound (`+infinity`).
    pub const UNBOUNDED_END: i64 = i64::MAX;

    /// Constructs a validated half-open interval `[start, end)`.
    pub fn new(start: i64, end: i64) -> Result<Self, AxiomError> {
        if start >= end {
            return Err(AxiomError::InvalidValidInterval { start, end });
        }
        Ok(Self { start, end })
    }

    /// Constructs an interval valid from `start` until `+infinity`.
    pub fn from(start: i64) -> Result<Self, AxiomError> {
        Self::new(start, Self::UNBOUNDED_END)
    }

    #[inline]
    pub const fn start(self) -> i64 {
        self.start
    }

    #[inline]
    pub const fn end(self) -> i64 {
        self.end
    }

    /// Returns `true` if `timestamp` lies within `[start, end)`.
    #[inline]
    pub const fn contains(self, timestamp: i64) -> bool {
        self.start <= timestamp && timestamp < self.end
    }

    /// Returns `true` if this interval overlaps `other` at any instant.
    #[inline]
    pub const fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}
