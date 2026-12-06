#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]
#![no_std]

//! Deterministic particle simulation and replay consistency for Bevy.
//!
//! Each particle receives a stable key
//! `(emitter id, emitter base seed, emitter-local sequence number)` and a derived subseed.
//! Random spawn parameters are generated from that subseed with a fixed `SplitMix64` stream, so
//! runs with the same command script produce identical particle states.
//!
//! Every frame stores [`ParticleTraceRecord`] values containing the required
//! emitter/seed/sequence/state structure. [`ReplayLog::verify_matches`] compares a recording
//! with a fresh replay particle by particle and returns the first divergence.

extern crate alloc;

mod config;
mod error;
mod plugin;
mod replay;
mod script;
mod seed;
mod simulation;
mod state;

pub use config::{EmitterConfig, ParticleSystemConfig};
pub use error::ParticleError;
pub use plugin::{
    ParticleCommandMessage, ParticleDiagnostics, ParticleEmitter, ParticleEmitterPaused,
    ParticleReplayPlugin, ParticleStepSettings,
};
pub use replay::{ReplayMismatch, ReplayMismatchKind, ReplayReport};
pub use script::{ParticleCommand, ParticleScript, ReplaySession};
pub use seed::{derive_particle_seed, splitmix64, DeterministicRng, EmitterId, ParticleKey};
pub use simulation::{FrameStats, Particle, ParticleSimulation};
pub use state::{FrameTrace, ParticleState, ParticleStatus, ParticleTraceRecord, ReplayLog};

/// Commonly used deterministic particle types and Bevy plugin.
pub mod prelude {
    #[doc(hidden)]
    pub use crate::{
        derive_particle_seed, DeterministicRng, EmitterConfig, EmitterId, ParticleCommand,
        ParticleCommandMessage, ParticleDiagnostics, ParticleEmitter, ParticleEmitterPaused,
        ParticleError, ParticleKey, ParticleReplayPlugin, ParticleScript, ParticleSimulation,
        ParticleState, ParticleStatus, ParticleStepSettings, ParticleSystemConfig,
        ParticleTraceRecord, ReplayLog, ReplayMismatch, ReplayMismatchKind, ReplayReport,
        ReplaySession,
    };
}
