use std::cmp::Ordering;
use std::hash::{Hash, Hasher};

use crate::id::Identity;

/// Canonicalized IEEE-754 `f64` with total ordering, equality, and hashing.
///
/// Normalizes `-0.0` to `+0.0` and all NaN payloads to a single canonical quiet NaN
/// so floating-point atoms can safely participate in `SlotKey`s and `BTreeMap`s.
#[derive(Debug, Clone, Copy)]
pub struct CanonicalF64(f64);

impl CanonicalF64 {
    const CANONICAL_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

    pub fn new(value: f64) -> Self {
        if value.is_nan() {
            Self(f64::from_bits(Self::CANONICAL_NAN_BITS))
        } else if value == 0.0 {
            Self(0.0)
        } else {
            Self(value)
        }
    }

    #[inline]
    pub const fn get(self) -> f64 {
        self.0
    }

    #[inline]
    pub fn to_bits(self) -> u64 {
        self.0.to_bits()
    }
}

impl PartialEq for CanonicalF64 {
    fn eq(&self, other: &Self) -> bool {
        self.to_bits() == other.to_bits()
    }
}

impl Eq for CanonicalF64 {}

impl Ord for CanonicalF64 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for CanonicalF64 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Hash for CanonicalF64 {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.to_bits().hash(state);
    }
}

/// Canonicalized IEEE-754 `f32` with total ordering, equality, and hashing.
#[derive(Debug, Clone, Copy)]
pub struct CanonicalF32(f32);

impl CanonicalF32 {
    const CANONICAL_NAN_BITS: u32 = 0x7fc0_0000;

    pub fn new(value: f32) -> Self {
        if value.is_nan() {
            Self(f32::from_bits(Self::CANONICAL_NAN_BITS))
        } else if value == 0.0 {
            Self(0.0)
        } else {
            Self(value)
        }
    }

    #[inline]
    pub const fn get(self) -> f32 {
        self.0
    }

    #[inline]
    pub fn to_bits(self) -> u32 {
        self.0.to_bits()
    }
}

impl PartialEq for CanonicalF32 {
    fn eq(&self, other: &Self) -> bool {
        self.to_bits() == other.to_bits()
    }
}

impl Eq for CanonicalF32 {}

impl Ord for CanonicalF32 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for CanonicalF32 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Hash for CanonicalF32 {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.to_bits().hash(state);
    }
}

/// Immutable typed literal value from the v1 Formal Data Model.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Literal {
    Null,
    Bool(bool),
    Int64(i64),
    UInt64(u64),
    Float64(CanonicalF64),
    Decimal128(i128),
    Timestamp(i64),
    Utf8(String),
    Bytes(Vec<u8>),
    VecF32(Vec<CanonicalF32>),
    BlobRef {
        sha256: [u8; 32],
        byte_len: u64,
        chunk_size: u32,
    },
}

/// Value bound to a `RoleId` inside an `Assertion`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Atom {
    /// Reference to any `Identity` (entity, role, kind, frame, or assertion ID).
    Ref(Identity),
    /// Immutable typed literal value.
    Lit(Literal),
}

impl Atom {
    #[inline]
    pub fn reference(id: impl Into<Identity>) -> Self {
        Self::Ref(id.into())
    }

    #[inline]
    pub fn utf8(value: impl Into<String>) -> Self {
        Self::Lit(Literal::Utf8(value.into()))
    }

    #[inline]
    pub const fn int64(value: i64) -> Self {
        Self::Lit(Literal::Int64(value))
    }

    #[inline]
    pub const fn uint64(value: u64) -> Self {
        Self::Lit(Literal::UInt64(value))
    }

    #[inline]
    pub const fn bool(value: bool) -> Self {
        Self::Lit(Literal::Bool(value))
    }

    #[inline]
    pub fn float64(value: f64) -> Self {
        Self::Lit(Literal::Float64(CanonicalF64::new(value)))
    }

    #[inline]
    pub const fn decimal128(value: i128) -> Self {
        Self::Lit(Literal::Decimal128(value))
    }

    #[inline]
    pub const fn timestamp(value: i64) -> Self {
        Self::Lit(Literal::Timestamp(value))
    }

    #[inline]
    pub fn bytes(value: Vec<u8>) -> Self {
        Self::Lit(Literal::Bytes(value))
    }

    #[inline]
    pub fn vec_f32(values: Vec<f32>) -> Self {
        Self::Lit(Literal::VecF32(
            values.into_iter().map(CanonicalF32::new).collect(),
        ))
    }

    #[inline]
    pub const fn blob_ref(sha256: [u8; 32], byte_len: u64, chunk_size: u32) -> Self {
        Self::Lit(Literal::BlobRef {
            sha256,
            byte_len,
            chunk_size,
        })
    }

    #[inline]
    pub const fn as_ref_id(&self) -> Option<Identity> {
        match self {
            Self::Ref(id) => Some(*id),
            Self::Lit(_) => None,
        }
    }

    #[inline]
    pub const fn is_ref(&self) -> bool {
        matches!(self, Self::Ref(_))
    }
}
