use core::fmt;

/// Stable identifier for a particle emitter.
///
/// The ID is part of every derived particle seed. Replays must use the same ID for the same
/// emitter instead of relying on ECS entity allocation or query iteration order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EmitterId(pub u64);

impl fmt::Display for EmitterId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "emitter#{}", self.0)
    }
}

/// The canonical identity of one particle within one recording.
///
/// `seed` is the per-particle subseed derived from the emitter identity, the emitter's base
/// seed, and the emitter-local monotonic particle sequence number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParticleKey {
    /// The emitter that created the particle.
    pub emitter: EmitterId,
    /// The emitter-local sequence number assigned at emission.
    pub particle_index: u64,
    /// The deterministic subseed used by this particle's random parameters.
    pub seed: u64,
}

impl ParticleKey {
    /// Builds the canonical key and derives its per-particle seed.
    pub fn derived(emitter: EmitterId, emitter_seed: u64, particle_index: u64) -> Self {
        Self {
            emitter,
            particle_index,
            seed: derive_particle_seed(emitter.0, emitter_seed, particle_index),
        }
    }
}

impl fmt::Display for ParticleKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "({}, index={}, seed={})",
            self.emitter, self.particle_index, self.seed
        )
    }
}
/// Derives a stable per-particle subseed.
///
/// The mixer is domain-separated and uses integer-only operations. In particular, seed zero is
/// not treated as "no seed": all three inputs are mixed through a fixed constant and the
/// `SplitMix64` avalanche mixer.
pub fn derive_particle_seed(emitter_id: u64, emitter_seed: u64, particle_index: u64) -> u64 {
    let mut state = 0x243f_6a88_85a3_08d3_u64;
    state = splitmix64(state ^ emitter_id.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    state = splitmix64(state ^ emitter_seed.wrapping_add(0xbf58_476d_1ce4_e5b9));
    state = splitmix64(state ^ particle_index.wrapping_mul(0x94d0_49bb_1331_11eb));
    state
}

/// Deterministic [`splitmix64`] generator used for one particle's fixed draw sequence.
///
/// A particle always consumes the same number and order of draws because spawn parameter
/// generation has no rejection loop or global RNG state.
#[derive(Clone, Debug)]
pub struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    /// Creates a generator from an exact seed.
    ///
    /// Seed zero is valid; the first draw advances the state by the fixed `SplitMix64` increment.
    pub const fn from_seed(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Returns the next deterministic `u64`.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        splitmix64(self.state)
    }

    /// Returns a deterministic value in `[0.0, 1.0)`.
    pub fn next_unit_f32(&mut self) -> f32 {
        let bits = self.next_u64() >> 40;
        bits as f32 * (1.0 / 16_777_216.0)
    }

    /// Returns a deterministic value in `[min, max]`.
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next_unit_f32()
    }

    /// Returns a deterministic value in `[-1.0, 1.0]`.
    pub fn signed_unit_f32(&mut self) -> f32 {
        self.range_f32(-1.0, 1.0)
    }
}

/// The `SplitMix64` finalizer.
pub fn splitmix64(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_zero_is_a_valid_and_non_degenerate_stream() {
        let derived = derive_particle_seed(0, 0, 0);
        assert_ne!(derived, 0);
        assert_eq!(derived, derive_particle_seed(0, 0, 0));

        let mut rng = DeterministicRng::from_seed(0);
        assert_ne!(rng.next_u64(), 0);
        assert!(rng.next_unit_f32() >= 0.0);
        assert!(rng.next_unit_f32() < 1.0);
    }

    #[test]
    fn emitter_and_index_change_the_derived_seed() {
        let first = derive_particle_seed(1, 42, 0);
        assert_ne!(first, derive_particle_seed(2, 42, 0));
        assert_ne!(first, derive_particle_seed(1, 43, 0));
        assert_ne!(first, derive_particle_seed(1, 42, 1));
    }

    #[test]
    fn rng_streams_are_reproducible() {
        let mut left = DeterministicRng::from_seed(0x1234_5678);
        let mut right = DeterministicRng::from_seed(0x1234_5678);
        let left_values: [f32; 8] = core::array::from_fn(|_| left.next_unit_f32());
        let right_values: [f32; 8] = core::array::from_fn(|_| right.next_unit_f32());
        assert_eq!(left_values, right_values);
    }
}
