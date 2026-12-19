use std::fmt;

/// Eternal, immutable, opaque 128-bit anchor of sameness across time,
/// structural evolution, and branches.
///
/// Axiom is homoiconic: entities, assertions, roles, kinds, provenance actors,
/// frames, and policies are all addressable by `Identity`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Identity(u128);

impl Identity {
    /// Creates an `Identity` from a raw 128-bit value.
    #[inline]
    pub const fn from_u128(value: u128) -> Self {
        Self(value)
    }

    /// Returns the raw 128-bit value.
    #[inline]
    pub const fn as_u128(self) -> u128 {
        self.0
    }

    /// Encodes this `Identity` in canonical little-endian byte order.
    #[inline]
    pub const fn to_le_bytes(self) -> [u8; 16] {
        self.0.to_le_bytes()
    }

    /// Decodes an `Identity` from canonical little-endian bytes.
    #[inline]
    pub const fn from_le_bytes(bytes: [u8; 16]) -> Self {
        Self(u128::from_le_bytes(bytes))
    }

    /// Derives a deterministic 128-bit `Identity` from a human-readable label
    /// using 128-bit FNV-1a (zero external dependencies).
    ///
    /// Useful for well-known system roles/kinds and deterministic test fixtures.
    pub const fn from_label(label: &str) -> Self {
        const FNV_OFFSET_BASIS_128: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
        const FNV_PRIME_128: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

        let bytes = label.as_bytes();
        let mut hash = FNV_OFFSET_BASIS_128;
        let mut i = 0;
        while i < bytes.len() {
            hash ^= bytes[i] as u128;
            hash = hash.wrapping_mul(FNV_PRIME_128);
            i += 1;
        }
        Self(hash)
    }
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id({:032x})", self.0)
    }
}

macro_rules! define_id_wrapper {
    ($name:ident, $doc:expr) => {
        #[doc = $doc]
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
        pub struct $name(Identity);

        impl $name {
            #[inline]
            pub const fn from_identity(id: Identity) -> Self {
                Self(id)
            }

            #[inline]
            pub const fn from_u128(value: u128) -> Self {
                Self(Identity::from_u128(value))
            }

            #[inline]
            pub const fn from_label(label: &str) -> Self {
                Self(Identity::from_label(label))
            }

            #[inline]
            pub const fn as_identity(self) -> Identity {
                self.0
            }

            #[inline]
            pub const fn to_le_bytes(self) -> [u8; 16] {
                self.0.to_le_bytes()
            }

            #[inline]
            pub const fn from_le_bytes(bytes: [u8; 16]) -> Self {
                Self(Identity::from_le_bytes(bytes))
            }
        }

        impl From<Identity> for $name {
            #[inline]
            fn from(id: Identity) -> Self {
                Self(id)
            }
        }

        impl From<$name> for Identity {
            #[inline]
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }
    };
}

define_id_wrapper!(
    AssertionId,
    "Unique immutable identifier of an `Assertion`."
);
define_id_wrapper!(
    RoleId,
    "Identifier of a named role inside an `Assertion`'s bindings."
);
define_id_wrapper!(KindId, "Identifier of an `Assertion` relation/fact kind.");
define_id_wrapper!(
    FrameId,
    "Identifier of a composable `Frame` (reality boundary)."
);
define_id_wrapper!(PolicyId, "Identifier of a conflict-resolution policy.");

impl AssertionId {
    /// Derives a deterministic, content-addressed `AssertionId` for a merge or
    /// conflict-resolution assertion from `(target, kind, sorted unique competing_aids)`.
    ///
    /// Guarantees identical resolution IDs across [`crate::MemoryFabric`] and durable engines
    /// without relying on volatile nonces.
    pub fn for_merge_resolution(
        target: FrameId,
        kind: KindId,
        competing_aids: &[AssertionId],
    ) -> Self {
        const FNV_OFFSET_BASIS_128: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
        const FNV_PRIME_128: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

        let mut sorted: Vec<AssertionId> = competing_aids.to_vec();
        sorted.sort();
        sorted.dedup();

        let mut hash = FNV_OFFSET_BASIS_128;
        let feed = |h: &mut u128, bytes: &[u8]| {
            for &b in bytes {
                *h ^= b as u128;
                *h = h.wrapping_mul(FNV_PRIME_128);
            }
        };

        feed(&mut hash, b"axiom:merge:v3:");
        feed(&mut hash, &target.to_le_bytes());
        feed(&mut hash, &kind.to_le_bytes());
        feed(&mut hash, &(sorted.len() as u64).to_le_bytes());
        for aid in sorted {
            feed(&mut hash, &aid.to_le_bytes());
        }
        Self::from_u128(hash)
    }
}
