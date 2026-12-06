use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use bevy_ecs::prelude::Resource;

use crate::config::{EmitterConfig, ParticleSystemConfig};
use crate::error::ParticleError;
use crate::seed::{derive_particle_seed, DeterministicRng, EmitterId, ParticleKey};
use crate::state::{FrameTrace, ParticleState, ParticleStatus, ParticleTraceRecord, ReplayLog};

/// One simulated particle with its identity and frame state.
#[derive(Clone, Debug)]
pub struct Particle {
    key: ParticleKey,
    emitter_seed: u64,
    state: ParticleState,
    gravity: f32,
    drag: f32,
}

impl Particle {
    /// Returns the immutable emitter/seed/index identity.
    pub const fn key(&self) -> ParticleKey {
        self.key
    }

    /// Returns the emitter's base seed used to derive this particle's subseed.
    pub const fn emitter_seed(&self) -> u64 {
        self.emitter_seed
    }

    /// Returns a copy of the current particle state.
    pub const fn state(&self) -> ParticleState {
        self.state
    }

    /// Returns the current position.
    pub const fn position(&self) -> [f32; 3] {
        self.state.position
    }

    /// Returns the current velocity.
    pub const fn velocity(&self) -> [f32; 3] {
        self.state.velocity
    }

    fn trace_record(&self) -> ParticleTraceRecord {
        ParticleTraceRecord {
            emitter: self.key.emitter,
            emitter_seed: self.emitter_seed,
            seed: self.key.seed,
            particle_index: self.key.particle_index,
            state: self.state,
        }
    }
}

/// Per-frame counters returned by [`ParticleSimulation::advance_frame`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// The completed one-based frame number.
    pub frame: u64,
    /// Active particles remaining after terminal particles were compacted.
    pub active_particles: usize,
    /// Records written to the replay log for this frame.
    pub recorded_particles: usize,
}

/// A deterministic, CPU-side particle simulation with optional full replay recording.
///
/// All random values for a particle are derived from its canonical key. There is no global RNG
/// and no dependence on ECS query order, wall-clock time, or hash-map iteration order.
#[derive(Clone, Debug, Resource)]
pub struct ParticleSimulation {
    config: ParticleSystemConfig,
    emitters: BTreeMap<EmitterId, EmitterRuntime>,
    particles: Vec<Particle>,
    lookup: BTreeMap<ParticleKey, usize>,
    frame: u64,
    log: ReplayLog,
    recording: bool,
}

#[derive(Clone, Debug)]
struct EmitterRuntime {
    config: EmitterConfig,
    sequence: u64,
    emission_accumulator: f32,
}

impl Default for ParticleSimulation {
    fn default() -> Self {
        Self::new(ParticleSystemConfig::default())
    }
}

impl ParticleSimulation {
    /// Creates an empty simulation. Recording is disabled until [`Self::set_recording`].
    pub fn new(config: ParticleSystemConfig) -> Self {
        let particles = Vec::with_capacity(config.particle_capacity_hint);
        Self {
            config,
            emitters: BTreeMap::new(),
            particles,
            lookup: BTreeMap::new(),
            frame: 0,
            log: ReplayLog::new(),
            recording: false,
        }
    }

    /// Enables full per-frame recording and returns the simulation for builder-style setup.
    pub fn with_recording(mut self) -> Self {
        self.recording = true;
        self
    }

    /// Enables or disables recording. Existing log frames are retained.
    pub fn set_recording(&mut self, enabled: bool) {
        self.recording = enabled;
    }

    /// Returns `true` if frame records are being appended.
    pub const fn recording_enabled(&self) -> bool {
        self.recording
    }

    /// Returns the recorded replay log.
    pub const fn recording(&self) -> &ReplayLog {
        &self.log
    }

    /// Takes ownership of the recording and leaves an empty log in the simulation.
    pub fn take_recording(&mut self) -> ReplayLog {
        core::mem::take(&mut self.log)
    }

    /// Returns the current completed frame number.
    pub const fn frame(&self) -> u64 {
        self.frame
    }

    /// Adds and validates an emitter.
    pub fn add_emitter(&mut self, config: EmitterConfig) -> Result<EmitterId, ParticleError> {
        config.validate()?;
        if self.emitters.contains_key(&config.id) {
            return Err(ParticleError::DuplicateEmitter(config.id));
        }
        let id = config.id;
        self.emitters.insert(
            id,
            EmitterRuntime {
                config,
                sequence: 0,
                emission_accumulator: 0.0,
            },
        );
        Ok(id)
    }

    /// Returns an emitter configuration.
    pub fn emitter_config(&self, id: EmitterId) -> Option<&EmitterConfig> {
        self.emitters.get(&id).map(|runtime| &runtime.config)
    }

    /// Returns the next sequence number that will be assigned to this emitter's particle.
    pub fn emitter_sequence(&self, id: EmitterId) -> Option<u64> {
        self.emitters.get(&id).map(|runtime| runtime.sequence)
    }

    /// Pauses or resumes an emitter's automatic and explicit burst emission.
    pub fn set_emitter_paused(&mut self, id: EmitterId, paused: bool) -> Result<(), ParticleError> {
        let runtime = self
            .emitters
            .get_mut(&id)
            .ok_or(ParticleError::EmitterNotFound(id))?;
        runtime.config.paused = paused;
        Ok(())
    }

    /// Emits `count` particles in one synchronous burst.
    ///
    /// Multiple calls before the next [`Self::advance_frame`] consume contiguous sequence
    /// numbers and therefore represent multiple emissions in the same frame.
    pub fn emit_burst(&mut self, id: EmitterId, count: usize) -> Result<usize, ParticleError> {
        if count == 0 {
            return Ok(0);
        }
        let paused = self
            .emitters
            .get(&id)
            .map(|runtime| runtime.config.paused)
            .ok_or(ParticleError::EmitterNotFound(id))?;
        if paused {
            return Err(ParticleError::EmitterPaused(id));
        }

        for _ in 0..count {
            let key = self.spawn_particle(id)?;
            self.lookup.insert(key, self.particles.len() - 1);
        }
        Ok(count)
    }

    /// Marks an active particle for early destruction.
    ///
    /// The destruction is represented as a `Despawned` tombstone in the next frame trace and
    /// the particle is compacted out after that frame's records are built.
    pub fn despawn_particle(&mut self, key: ParticleKey) -> Result<(), ParticleError> {
        let index = *self
            .lookup
            .get(&key)
            .ok_or(ParticleError::ParticleNotFound(key))?;
        self.particles[index].state.status = ParticleStatus::Despawned;
        Ok(())
    }

    /// Advances the simulation by one deterministic frame and records its per-particle state.
    pub fn advance_frame(&mut self, dt_seconds: f32) -> Result<FrameStats, ParticleError> {
        if !dt_seconds.is_finite() || dt_seconds < 0.0 {
            return Err(ParticleError::InvalidDeltaSeconds);
        }

        self.frame = self.frame.saturating_add(1);
        let frame = self.frame;

        let mut automatic_bursts: Vec<(EmitterId, usize)> = Vec::new();
        for runtime in self.emitters.values_mut() {
            if runtime.config.paused || runtime.config.emission_rate_per_second == 0.0 {
                continue;
            }
            runtime.emission_accumulator += dt_seconds * runtime.config.emission_rate_per_second;
            if runtime.emission_accumulator >= 1.0 {
                let due = runtime.emission_accumulator as u64;
                runtime.emission_accumulator -= due as f32;
                let count = usize::try_from(due).unwrap_or(usize::MAX);
                if count > 0 {
                    automatic_bursts.push((runtime.config.id, count));
                }
            }
        }
        for (id, count) in automatic_bursts {
            self.emit_burst(id, count)?;
        }

        for particle in &mut self.particles {
            if particle.state.status != ParticleStatus::Alive {
                continue;
            }

            particle.state.age_seconds += dt_seconds;
            particle.state.velocity[1] -= particle.gravity * dt_seconds;
            let damping = (1.0 - particle.drag * dt_seconds).clamp(0.0, 1.0);
            for component in &mut particle.state.velocity {
                *component *= damping;
            }
            for axis in 0..3 {
                particle.state.position[axis] += particle.state.velocity[axis] * dt_seconds;
            }

            if particle.state.age_seconds >= particle.state.lifetime_seconds {
                particle.state.status = ParticleStatus::Expired;
            }
        }

        let recorded_particles = if self.recording {
            let mut records =
                Vec::with_capacity(self.config.trace_capacity_hint.max(self.particles.len()));
            records.extend(self.particles.iter().map(Particle::trace_record));
            let count = records.len();
            self.log.push_frame(FrameTrace { frame, records });
            count
        } else {
            0
        };

        let has_terminal_particles = self
            .particles
            .iter()
            .any(|particle| particle.state.status != ParticleStatus::Alive);
        if has_terminal_particles {
            self.particles
                .retain(|particle| particle.state.status == ParticleStatus::Alive);
            self.lookup.clear();
            for (index, particle) in self.particles.iter().enumerate() {
                self.lookup.insert(particle.key, index);
            }
        }

        Ok(FrameStats {
            frame,
            active_particles: self.particles.len(),
            recorded_particles,
        })
    }

    /// Returns all currently stored particles, including terminal tombstones not yet compacted.
    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }

    /// Returns a particle by canonical key.
    pub fn particle(&self, key: &ParticleKey) -> Option<&Particle> {
        self.lookup.get(key).map(|index| &self.particles[*index])
    }

    /// Returns the number of particles still marked alive.
    pub fn active_particle_count(&self) -> usize {
        self.particles
            .iter()
            .filter(|particle| particle.state.status == ParticleStatus::Alive)
            .count()
    }

    fn spawn_particle(&mut self, id: EmitterId) -> Result<ParticleKey, ParticleError> {
        let runtime = self
            .emitters
            .get_mut(&id)
            .ok_or(ParticleError::EmitterNotFound(id))?;
        if runtime.config.paused {
            return Err(ParticleError::EmitterPaused(id));
        }

        let particle_index = runtime.sequence;
        runtime.sequence = runtime
            .sequence
            .checked_add(1)
            .ok_or(ParticleError::SequenceOverflow(id))?;
        let config = runtime.config;

        let seed = derive_particle_seed(config.id.0, config.seed, particle_index);
        let mut rng = DeterministicRng::from_seed(seed);

        let speed = rng.range_f32(config.min_speed, config.max_speed);
        let direction = [
            rng.signed_unit_f32(),
            rng.signed_unit_f32(),
            rng.signed_unit_f32(),
        ];
        let velocity = [
            direction[0] * speed,
            direction[1] * speed,
            direction[2] * speed,
        ];

        let offset = [
            rng.signed_unit_f32() * config.spawn_radius,
            rng.signed_unit_f32() * config.spawn_radius,
            rng.signed_unit_f32() * config.spawn_radius,
        ];
        let lifetime = rng.range_f32(config.min_lifetime_seconds, config.max_lifetime_seconds);
        let size_scale = rng.range_f32(0.8, 1.2);

        let key = ParticleKey {
            emitter: config.id,
            particle_index,
            seed,
        };
        let particle = Particle {
            key,
            emitter_seed: config.seed,
            state: ParticleState {
                position: [
                    config.position[0] + offset[0],
                    config.position[1] + offset[1],
                    config.position[2] + offset[2],
                ],
                velocity,
                age_seconds: 0.0,
                lifetime_seconds: lifetime,
                size: config.size * size_scale,
                status: ParticleStatus::Alive,
            },
            gravity: config.gravity,
            drag: config.drag,
        };
        self.particles.push(particle);
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_emitter(seed: u64) -> EmitterConfig {
        EmitterConfig::new(EmitterId(1), seed)
            .with_speed_range(1.0, 2.0)
            .with_lifetime_range(10.0, 20.0)
    }

    #[test]
    fn independent_runs_produce_identical_records() {
        let mut first = ParticleSimulation::default().with_recording();
        let mut second = ParticleSimulation::default().with_recording();
        first.add_emitter(test_emitter(0)).unwrap();
        second.add_emitter(test_emitter(0)).unwrap();
        first.emit_burst(EmitterId(1), 8).unwrap();
        second.emit_burst(EmitterId(1), 8).unwrap();
        first.advance_frame(1.0 / 60.0).unwrap();
        second.advance_frame(1.0 / 60.0).unwrap();

        let first_log = first.take_recording();
        let second_log = second.take_recording();
        first_log.verify_matches(&second_log).unwrap();
    }

    #[test]
    fn invalid_delta_is_rejected() {
        let mut simulation = ParticleSimulation::default();
        assert_eq!(
            simulation.advance_frame(-1.0).unwrap_err(),
            ParticleError::InvalidDeltaSeconds
        );
        assert_eq!(
            simulation.advance_frame(f32::NAN).unwrap_err(),
            ParticleError::InvalidDeltaSeconds
        );
    }
}
