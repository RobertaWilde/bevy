use core::fmt;

use crate::seed::{EmitterId, ParticleKey};

/// Errors returned by deterministic particle simulation and replay operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParticleError {
    /// An emitter with the same [`EmitterId`] already exists.
    DuplicateEmitter(EmitterId),
    /// The requested emitter does not exist.
    EmitterNotFound(EmitterId),
    /// The emitter is paused and therefore did not accept a burst.
    EmitterPaused(EmitterId),
    /// The requested particle key is not present in the active simulation.
    ParticleNotFound(ParticleKey),
    /// A frame delta was negative, infinite, or `NaN`.
    InvalidDeltaSeconds,
    /// An emitter configuration failed validation.
    InvalidConfig(&'static str),
    /// An emitter's per-sequence particle index exhausted `u64`.
    SequenceOverflow(EmitterId),
}

impl fmt::Display for ParticleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateEmitter(id) => write!(f, "duplicate particle emitter {id:?}"),
            Self::EmitterNotFound(id) => write!(f, "particle emitter {id:?} was not found"),
            Self::EmitterPaused(id) => write!(f, "particle emitter {id:?} is paused"),
            Self::ParticleNotFound(key) => {
                write!(f, "particle {key:?} was not found")
            }
            Self::InvalidDeltaSeconds => {
                write!(f, "particle frame delta must be finite and non-negative")
            }
            Self::InvalidConfig(reason) => write!(f, "invalid particle emitter config: {reason}"),
            Self::SequenceOverflow(id) => {
                write!(f, "particle sequence for emitter {id:?} overflowed u64")
            }
        }
    }
}

impl core::error::Error for ParticleError {}
