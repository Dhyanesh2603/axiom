use std::fmt;

use crate::id::{AssertionId, FrameId, KindId};
use crate::time::HlcTimestamp;

/// A conflict between competing assertions occupying the same logical slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotConflict {
    pub kind: KindId,
    pub target_assertions: Vec<AssertionId>,
    pub source_assertions: Vec<AssertionId>,
}

/// Errors produced when validating or executing operations against Axiom's 10 invariants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxiomError {
    /// An assertion must bind at least one role.
    EmptyBindings,
    /// Axiom 1: An assertion ID already exists and cannot be overwritten.
    DuplicateAssertion(AssertionId),
    /// Axiom 2: A `supersedes` or `causes` link would introduce a cycle or self-edge.
    CausalCycle {
        assertion: AssertionId,
        target: AssertionId,
    },
    /// Axiom 3: A `supersedes` or `causes` target does not exist in the frame's causal closure.
    DanglingSupersession {
        assertion: AssertionId,
        missing: AssertionId,
    },
    /// A referenced assertion does not exist in the fabric or frame closure.
    AssertionNotFound(AssertionId),
    /// A referenced frame does not exist.
    FrameNotFound(FrameId),
    /// A frame already exists with this ID.
    DuplicateFrame(FrameId),
    /// A pinned historical frame is immutable and cannot accept writes or merges.
    ReadOnlyPinnedFrame(FrameId),
    /// Axiom 6: `t_assert` must be strictly greater than every `supersedes` and `causes` parent.
    NonMonotonicAssertionTime {
        assertion: AssertionId,
        child_time: HlcTimestamp,
        parent: AssertionId,
        parent_time: HlcTimestamp,
    },
    /// Axiom 7: Validity interval must satisfy `start < end`.
    InvalidValidInterval { start: i64, end: i64 },
    /// Axiom 8: Competing active assertions occupy the same `(kind, slot_key)` under `Strict` policy.
    StrictSlotConflict { conflicts: Vec<SlotConflict> },
    /// A lattice merge policy could not be applied to the conflicting bindings.
    InvalidLatticeMerge { kind: KindId, reason: String },
    /// Hybrid logical clock cannot advance beyond `(u64::MAX, u32::MAX)`.
    ClockOverflow,
}

impl fmt::Display for AxiomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyBindings => write!(f, "assertion must contain at least one role binding"),
            Self::DuplicateAssertion(aid) => {
                write!(f, "axiom 1 violation: duplicate assertion id {aid}")
            }
            Self::CausalCycle { assertion, target } => {
                write!(
                    f,
                    "axiom 2 violation: causal cycle from assertion {assertion} to {target}"
                )
            }
            Self::DanglingSupersession { assertion, missing } => {
                write!(
                    f,
                    "axiom 3 violation: assertion {assertion} references missing ancestor {missing}"
                )
            }
            Self::AssertionNotFound(aid) => write!(f, "assertion not found: {aid}"),
            Self::FrameNotFound(fid) => write!(f, "frame not found: {fid}"),
            Self::DuplicateFrame(fid) => write!(f, "duplicate frame id: {fid}"),
            Self::ReadOnlyPinnedFrame(fid) => {
                write!(f, "cannot mutate read-only pinned frame {fid}")
            }
            Self::NonMonotonicAssertionTime {
                assertion,
                child_time,
                parent,
                parent_time,
            } => write!(
                f,
                "axiom 6 violation: assertion {assertion} ({child_time}) is not strictly after parent {parent} ({parent_time})"
            ),
            Self::InvalidValidInterval { start, end } => {
                write!(
                    f,
                    "axiom 7 violation: invalid validity interval [{start}, {end})"
                )
            }
            Self::StrictSlotConflict { conflicts } => {
                write!(
                    f,
                    "axiom 8 violation: {} strict slot-key conflict(s)",
                    conflicts.len()
                )
            }
            Self::InvalidLatticeMerge { kind, reason } => {
                write!(f, "invalid lattice merge for kind {kind}: {reason}")
            }
            Self::ClockOverflow => {
                write!(f, "hybrid logical clock overflow at (u64::MAX, u32::MAX)")
            }
        }
    }
}

impl std::error::Error for AxiomError {}
