use crate::error::ParticleError;
use crate::seed::EmitterId;

/// Configuration for one deterministic particle emitter.
///
/// Every random initial parameter is derived from `(id, seed, sequence)`. Changing the base
/// seed changes the complete stream while keeping the same emitter and sequence layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmitterConfig {
    /// Stable emitter identifier used in seed derivation and trace keys.
    pub id: EmitterId,
    /// Base seed supplied by the application or recording. Seed zero is valid.
    pub seed: u64,
    /// Emitter world position used as the spawn origin.
    pub position: [f32; 3],
    /// Optional random spawn offset radius around [`Self::position`].
    pub spawn_radius: f32,
    /// Automatic emissions per simulation second. Zero disables automatic emission.
    pub emission_rate_per_second: f32,
    /// Minimum initial speed in units per second.
    pub min_speed: f32,
    /// Maximum initial speed in units per second.
    pub max_speed: f32,
    /// Minimum particle lifetime in seconds.
    pub min_lifetime_seconds: f32,
    /// Maximum particle lifetime in seconds.
    pub max_lifetime_seconds: f32,
    /// Downward acceleration applied to the Y velocity component.
    pub gravity: f32,
    /// Linear velocity damping coefficient.
    pub drag: f32,
    /// Base visual size; each particle receives a deterministic variation around it.
    pub size: f32,
    /// Whether automatic and explicit burst emission is blocked.
    pub paused: bool,
}

impl EmitterConfig {
    /// Creates a emitter with sensible neutral defaults and the given identity/seed.
    pub fn new(id: EmitterId, seed: u64) -> Self {
        Self {
            id,
            seed,
            position: [0.0, 0.0, 0.0],
            spawn_radius: 0.1,
            emission_rate_per_second: 0.0,
            min_speed: 1.0,
            max_speed: 3.0,
            min_lifetime_seconds: 2.0,
            max_lifetime_seconds: 4.0,
            gravity: -2.0,
            drag: 0.15,
            size: 1.0,
            paused: false,
        }
    }

    /// Sets the emitter position.
    pub const fn with_position(mut self, position: [f32; 3]) -> Self {
        self.position = position;
        self
    }

    /// Sets the automatic emission rate.
    pub const fn with_emission_rate(mut self, rate_per_second: f32) -> Self {
        self.emission_rate_per_second = rate_per_second;
        self
    }

    /// Sets the random initial speed range.
    pub const fn with_speed_range(mut self, min_speed: f32, max_speed: f32) -> Self {
        self.min_speed = min_speed;
        self.max_speed = max_speed;
        self
    }

    /// Sets the random lifetime range.
    pub const fn with_lifetime_range(
        mut self,
        min_lifetime_seconds: f32,
        max_lifetime_seconds: f32,
    ) -> Self {
        self.min_lifetime_seconds = min_lifetime_seconds;
        self.max_lifetime_seconds = max_lifetime_seconds;
        self
    }

    /// Sets gravity, drag, and base size.
    pub const fn with_motion(mut self, gravity: f32, drag: f32, size: f32) -> Self {
        self.gravity = gravity;
        self.drag = drag;
        self.size = size;
        self
    }

    /// Sets the initial paused state.
    pub const fn with_paused(mut self, paused: bool) -> Self {
        self.paused = paused;
        self
    }

    /// Validates numeric ranges that would otherwise make deterministic simulation invalid.
    pub fn validate(&self) -> Result<(), ParticleError> {
        let finite = |value: f32| value.is_finite();
        if ![
            self.spawn_radius,
            self.emission_rate_per_second,
            self.min_speed,
            self.max_speed,
            self.min_lifetime_seconds,
            self.max_lifetime_seconds,
            self.gravity,
            self.drag,
            self.size,
        ]
        .iter()
        .all(|value| finite(*value))
        {
            return Err(ParticleError::InvalidConfig(
                "all numeric values must be finite",
            ));
        }
        if self.spawn_radius < 0.0
            || self.emission_rate_per_second < 0.0
            || self.min_speed < 0.0
            || self.max_speed < self.min_speed
            || self.min_lifetime_seconds < 0.0
            || self.max_lifetime_seconds < self.min_lifetime_seconds
            || self.drag < 0.0
            || self.size < 0.0
        {
            return Err(ParticleError::InvalidConfig(
                "ranges must be non-negative and ordered",
            ));
        }
        Ok(())
    }
}

/// Global simulation settings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParticleSystemConfig {
    /// Capacity hint for the active particle vector.
    pub particle_capacity_hint: usize,
    /// Capacity hint for one frame's trace record vector.
    pub trace_capacity_hint: usize,
}

impl ParticleSystemConfig {
    /// Creates settings with explicit capacity hints.
    pub const fn with_capacity_hints(
        particle_capacity_hint: usize,
        trace_capacity_hint: usize,
    ) -> Self {
        Self {
            particle_capacity_hint,
            trace_capacity_hint,
        }
    }
}
