//! Pure-Rust deterministic PRNG (SplitMix64 seeder + Xoshiro256++ core).

/// Zero-dependency, reproducible pseudorandom generator for deterministic simulation.
#[derive(Debug, Clone)]
pub struct SimRng {
    state: [u64; 4],
}

impl SimRng {
    /// Seeds a new `SimRng` from a 64-bit seed via SplitMix64 expansion.
    pub fn new(mut seed: u64) -> Self {
        let mut state = [0u64; 4];
        for slot in &mut state {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            *slot = z ^ (z >> 31);
        }
        Self { state }
    }

    /// Generates the next 64-bit pseudorandom value using Xoshiro256++.
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let result = self.state[0]
            .wrapping_add(self.state[3])
            .rotate_left(23)
            .wrapping_add(self.state[0]);

        let t = self.state[1] << 17;
        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);

        result
    }

    /// Returns a uniformly-distributed index in `0..upper` (panics if `upper == 0`).
    #[inline]
    pub fn gen_range(&mut self, upper: usize) -> usize {
        assert!(upper > 0, "gen_range upper bound must be > 0");
        (self.next_u64() as usize) % upper
    }

    /// Returns `true` with approximate probability `num / denom`.
    #[inline]
    pub fn gen_bool(&mut self, num: u64, denom: u64) -> bool {
        assert!(denom > 0, "gen_bool denom must be > 0");
        (self.next_u64() % denom) < num
    }
}
