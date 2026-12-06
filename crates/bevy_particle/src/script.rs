use alloc::vec::Vec;

use crate::config::EmitterConfig;
use crate::error::ParticleError;
use crate::seed::{EmitterId, ParticleKey};
use crate::simulation::ParticleSimulation;
use crate::state::ReplayLog;

/// A deterministic command that can be recorded as a replay script.
#[derive(Clone, Debug, PartialEq)]
pub enum ParticleCommand {
    /// Adds an emitter with its full configuration.
    AddEmitter(EmitterConfig),
    /// Emits one burst containing `count` particles.
    EmitBurst {
        /// Target emitter.
        emitter: EmitterId,
        /// Number of particles to emit.
        count: usize,
    },
    /// Changes an emitter's paused state.
    SetPaused {
        /// Target emitter.
        emitter: EmitterId,
        /// New paused state.
        paused: bool,
    },
    /// Marks a particle for early destruction.
    Despawn(ParticleKey),
    /// Advances one fixed simulation frame.
    Advance {
        /// Frame delta in seconds.
        dt_seconds: f32,
    },
}

impl ParticleSimulation {
    /// Applies one deterministic script command.
    pub fn apply_command(&mut self, command: &ParticleCommand) -> Result<(), ParticleError> {
        match command {
            ParticleCommand::AddEmitter(config) => {
                self.add_emitter(*config)?;
            }
            ParticleCommand::EmitBurst { emitter, count } => {
                self.emit_burst(*emitter, *count)?;
            }
            ParticleCommand::SetPaused { emitter, paused } => {
                self.set_emitter_paused(*emitter, *paused)?;
            }
            ParticleCommand::Despawn(key) => {
                self.despawn_particle(*key)?;
            }
            ParticleCommand::Advance { dt_seconds } => {
                self.advance_frame(*dt_seconds)?;
            }
        }
        Ok(())
    }
}

/// An ordered, reusable deterministic particle scenario.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParticleScript {
    commands: Vec<ParticleCommand>,
}

impl ParticleScript {
    /// Creates an empty script.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a command and returns `&mut self` for fluent construction.
    pub fn push(&mut self, command: ParticleCommand) -> &mut Self {
        self.commands.push(command);
        self
    }

    /// Returns the script commands in execution order.
    pub fn commands(&self) -> &[ParticleCommand] {
        &self.commands
    }

    /// Runs the script on a fresh recording simulation and returns its log.
    pub fn run(&self) -> Result<ReplayLog, ParticleError> {
        let mut simulation = ParticleSimulation::default().with_recording();
        for command in &self.commands {
            simulation.apply_command(command)?;
        }
        Ok(simulation.take_recording())
    }
}

/// A recorded scenario plus a fresh replay runner.
///
/// [`ReplaySession::replay`] executes the same command script on a new simulation and compares
/// every `(emitter, seed, particle index)` record against the original recording.
#[derive(Clone, Debug)]
pub struct ReplaySession {
    script: ParticleScript,
    recording: ReplayLog,
}

impl ReplaySession {
    /// Records a script once.
    pub fn record(script: ParticleScript) -> Result<Self, ParticleError> {
        let recording = script.run()?;
        Ok(Self { script, recording })
    }

    /// Returns the authoritative recording.
    pub const fn recording(&self) -> &ReplayLog {
        &self.recording
    }

    /// Re-runs the script and performs the full per-particle consistency check.
    pub fn replay(&self) -> Result<crate::replay::ReplayReport, crate::replay::ReplayMismatch> {
        let replay_log = self
            .script
            .run()
            .map_err(|error| crate::replay::ReplayMismatch {
                frame: self.recording.frame_count() as u64,
                kind: crate::replay::ReplayMismatchKind::FrameCount,
                key: None,
                expected_state: None,
                actual_state: None,
                detail: alloc::format!("replay script failed before comparison: {error}"),
            })?;
        self.recording.verify_matches(&replay_log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EmitterConfig;

    fn script_with_seed_zero() -> ParticleScript {
        let mut script = ParticleScript::new();
        script.push(ParticleCommand::AddEmitter(EmitterConfig::new(
            EmitterId(0),
            0,
        )));
        script.push(ParticleCommand::EmitBurst {
            emitter: EmitterId(0),
            count: 4,
        });
        script.push(ParticleCommand::Advance {
            dt_seconds: 1.0 / 60.0,
        });
        script
    }

    #[test]
    fn session_replay_matches_recording() {
        let session = ReplaySession::record(script_with_seed_zero()).unwrap();
        let report = session.replay().unwrap();
        assert_eq!(report.frames_compared, 1);
        assert_eq!(report.particles_compared, 4);
    }
}
