use alloc::vec::Vec;

use crate::seed::{EmitterId, ParticleKey};

/// Lifecycle status recorded for a particle in one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParticleStatus {
    /// The particle was simulated and remains active after the frame.
    #[default]
    Alive,
    /// The particle reached its lifetime during the frame and was removed.
    Expired,
    /// The particle was explicitly destroyed before or during the frame and was removed.
    Despawned,
}

/// The complete deterministic observable state of one particle.
///
/// Floating-point values are compared by their bit patterns during replay verification so
/// signed zero and every computed bit are treated consistently.
#[derive(Clone, Copy, Debug)]
pub struct ParticleState {
    /// World-space position in Bevy-compatible XYZ order.
    pub position: [f32; 3],
    /// World-space velocity in units per second.
    pub velocity: [f32; 3],
    /// Elapsed simulation time in seconds.
    pub age_seconds: f32,
    /// Total lifetime in seconds.
    pub lifetime_seconds: f32,
    /// Visual size parameter used by renderers.
    pub size: f32,
    /// Current lifecycle status.
    pub status: ParticleStatus,
}

impl PartialEq for ParticleState {
    fn eq(&self, other: &Self) -> bool {
        self.position.map(f32::to_bits) == other.position.map(f32::to_bits)
            && self.velocity.map(f32::to_bits) == other.velocity.map(f32::to_bits)
            && self.age_seconds.to_bits() == other.age_seconds.to_bits()
            && self.lifetime_seconds.to_bits() == other.lifetime_seconds.to_bits()
            && self.size.to_bits() == other.size.to_bits()
            && self.status == other.status
    }
}

impl Eq for ParticleState {}

impl ParticleState {
    /// Returns `true` if every state bit, including float bits and status, is identical.
    pub fn exact_eq(&self, other: &Self) -> bool {
        self == other
    }

    /// Returns the position as a three-component array.
    pub const fn position(&self) -> [f32; 3] {
        self.position
    }

    /// Returns the velocity as a three-component array.
    pub const fn velocity(&self) -> [f32; 3] {
        self.velocity
    }
}

/// One structural `emitter - seed - particle index - state` record.
///
/// A replay log contains one record for every particle present at the end of a frame,
/// including terminal `Expired` and `Despawned` tombstones before those particles are removed
/// from the active simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParticleTraceRecord {
    /// The emitter that owns the particle.
    pub emitter: EmitterId,
    /// The base seed configured on the emitter.
    pub emitter_seed: u64,
    /// The derived per-particle seed.
    pub seed: u64,
    /// The emitter-local monotonic particle sequence number.
    pub particle_index: u64,
    /// The particle state after advancing the frame.
    pub state: ParticleState,
}

impl ParticleTraceRecord {
    /// Returns the canonical particle key for this record.
    pub const fn key(&self) -> ParticleKey {
        ParticleKey {
            emitter: self.emitter,
            particle_index: self.particle_index,
            seed: self.seed,
        }
    }
}

/// All per-particle records produced by one simulation frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameTrace {
    /// One-based deterministic frame number.
    pub frame: u64,
    /// Particle records in simulation emission/storage order.
    pub records: Vec<ParticleTraceRecord>,
}

impl FrameTrace {
    /// Creates an empty frame trace.
    pub fn new(frame: u64) -> Self {
        Self {
            frame,
            records: Vec::new(),
        }
    }

    /// Returns the number of particle records in this frame.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Returns `true` if this frame has no records.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// An ordered recording of all frames in one deterministic run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayLog {
    pub(crate) frames: Vec<FrameTrace>,
}

impl ReplayLog {
    /// Creates an empty replay log.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a frame trace.
    pub fn push_frame(&mut self, frame: FrameTrace) {
        self.frames.push(frame);
    }

    /// Returns all recorded frames.
    pub fn frames(&self) -> &[FrameTrace] {
        &self.frames
    }

    /// Returns the number of recorded frames.
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Returns the total number of per-particle records across all frames.
    pub fn record_count(&self) -> usize {
        self.frames.iter().map(FrameTrace::len).sum()
    }
}
