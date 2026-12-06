use bevy_app::{App, Plugin, Update};
use bevy_ecs::message::{Message, MessageReader};
use bevy_ecs::prelude::{Component, Query, Res, ResMut, Resource};
use bevy_ecs::schedule::IntoScheduleConfigs;

use crate::config::EmitterConfig;
use crate::error::ParticleError;
use crate::script::ParticleCommand;
use crate::seed::EmitterId;
use crate::simulation::ParticleSimulation;

/// A Bevy message wrapping one deterministic particle command.
#[derive(Clone, Debug, Message)]
pub struct ParticleCommandMessage(pub ParticleCommand);

/// Fixed frame timing used by the plugin's optional automatic advance system.
///
/// A fixed delta keeps recording and replay independent of host frame rate and wall-clock time.
#[derive(Clone, Copy, Debug, Default, Resource)]
pub struct ParticleStepSettings {
    /// If `Some`, every `Update` applies one frame with this delta.
    pub fixed_dt_seconds: Option<f32>,
}

/// Diagnostics for commands rejected by the resource-owned simulation.
#[derive(Clone, Debug, Default, Resource)]
pub struct ParticleDiagnostics {
    /// Number of commands that returned a [`ParticleError`].
    pub rejected_commands: u64,
    /// The most recent command or frame error.
    pub last_error: Option<ParticleError>,
}

/// ECS component marking an entity as a particle emitter.
///
/// The plugin's sync system registers the emitter in the deterministic
/// [`ParticleSimulation`] resource. Insert [`ParticleEmitterPaused`] to pause emission.
#[derive(Clone, Debug, Component)]
pub struct ParticleEmitter {
    /// Stable emitter identity used by seeds and trace keys.
    pub id: EmitterId,
    /// Full deterministic emitter configuration.
    pub config: EmitterConfig,
}

impl ParticleEmitter {
    /// Creates an emitter component with default motion settings.
    pub fn new(id: EmitterId, seed: u64) -> Self {
        Self {
            id,
            config: EmitterConfig::new(id, seed),
        }
    }

    /// Creates an emitter component from a complete configuration.
    pub fn with_config(config: EmitterConfig) -> Self {
        let id = config.id;
        Self { id, config }
    }
}

/// Marker component that pauses a [`ParticleEmitter`].
#[derive(Clone, Copy, Debug, Default, Component)]
pub struct ParticleEmitterPaused;

/// Installs the deterministic particle simulation, command messages, and ECS emitter sync.
#[derive(Clone, Debug)]
pub struct ParticleReplayPlugin {
    fixed_dt_seconds: Option<f32>,
    record: bool,
}

impl Default for ParticleReplayPlugin {
    fn default() -> Self {
        Self {
            fixed_dt_seconds: None,
            record: true,
        }
    }
}

impl ParticleReplayPlugin {
    /// Creates a plugin without automatic frame advancement.
    ///
    /// Call [`ParticleSimulation::advance_frame`] from your own system or send
    /// [`ParticleCommand::Advance`] messages.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures one fixed simulation step per `Update`.
    pub const fn with_fixed_dt(mut self, dt_seconds: f32) -> Self {
        self.fixed_dt_seconds = Some(dt_seconds);
        self
    }

    /// Enables or disables full per-frame replay recording.
    pub const fn with_recording(mut self, record: bool) -> Self {
        self.record = record;
        self
    }
}

impl Plugin for ParticleReplayPlugin {
    fn build(&self, app: &mut App) {
        let mut simulation = ParticleSimulation::default();
        simulation.set_recording(self.record);

        app.insert_resource(simulation)
            .insert_resource(ParticleStepSettings {
                fixed_dt_seconds: self.fixed_dt_seconds,
            })
            .insert_resource(ParticleDiagnostics::default())
            .add_message::<ParticleCommandMessage>()
            .add_systems(
                Update,
                (
                    sync_emitter_components,
                    apply_particle_commands,
                    advance_fixed_particles,
                )
                    .chain(),
            );
    }
}

fn sync_emitter_components(
    emitters: Query<(&ParticleEmitter, Option<&ParticleEmitterPaused>)>,
    mut simulation: ResMut<ParticleSimulation>,
    mut diagnostics: ResMut<ParticleDiagnostics>,
) {
    for (emitter, paused_marker) in &emitters {
        let paused = paused_marker.is_some();
        if simulation.emitter_config(emitter.id).is_none() {
            let mut config = emitter.config;
            config.paused = paused;
            if let Err(error) = simulation.add_emitter(config) {
                record_error(&mut diagnostics, error);
            }
        } else if let Err(error) = simulation.set_emitter_paused(emitter.id, paused) {
            record_error(&mut diagnostics, error);
        }
    }
}

fn apply_particle_commands(
    mut commands: MessageReader<ParticleCommandMessage>,
    mut simulation: ResMut<ParticleSimulation>,
    mut diagnostics: ResMut<ParticleDiagnostics>,
) {
    for message in commands.read() {
        if let Err(error) = simulation.apply_command(&message.0) {
            record_error(&mut diagnostics, error);
        }
    }
}

fn advance_fixed_particles(
    settings: Res<ParticleStepSettings>,
    mut simulation: ResMut<ParticleSimulation>,
    mut diagnostics: ResMut<ParticleDiagnostics>,
) {
    if let Some(dt_seconds) = settings.fixed_dt_seconds
        && let Err(error) = simulation.advance_frame(dt_seconds)
    {
        record_error(&mut diagnostics, error);
    }
}

fn record_error(diagnostics: &mut ParticleDiagnostics, error: ParticleError) {
    diagnostics.rejected_commands = diagnostics.rejected_commands.saturating_add(1);
    diagnostics.last_error = Some(error);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::derive_particle_seed;

    #[test]
    fn plugin_applies_same_frame_burst_and_records_keys() {
        let mut app = App::new();
        app.add_plugins(ParticleReplayPlugin::new().with_fixed_dt(1.0 / 60.0));

        app.world_mut()
            .write_message(ParticleCommandMessage(ParticleCommand::AddEmitter(
                EmitterConfig::new(EmitterId(7), 0),
            )));
        app.world_mut()
            .write_message(ParticleCommandMessage(ParticleCommand::EmitBurst {
                emitter: EmitterId(7),
                count: 3,
            }));
        app.update();

        let simulation = app.world().resource::<ParticleSimulation>();
        assert_eq!(simulation.frame(), 1);
        assert_eq!(simulation.active_particle_count(), 3);
        let frame = &simulation.recording().frames()[0];
        assert_eq!(frame.frame, 1);
        assert_eq!(frame.records.len(), 3);
        assert_eq!(frame.records[0].emitter, EmitterId(7));
        assert_eq!(frame.records[0].particle_index, 0);
        assert_eq!(frame.records[0].seed, derive_particle_seed(7, 0, 0));
        assert_eq!(
            app.world()
                .resource::<ParticleDiagnostics>()
                .rejected_commands,
            0
        );
    }

    #[test]
    fn emitter_component_pause_marker_blocks_automatic_emission() {
        let mut app = App::new();
        app.add_plugins(ParticleReplayPlugin::new().with_fixed_dt(1.0 / 60.0));
        app.world_mut().spawn((
            ParticleEmitter::with_config(
                EmitterConfig::new(EmitterId(9), 12)
                    .with_emission_rate(120.0)
                    .with_paused(false),
            ),
            ParticleEmitterPaused,
        ));

        for _ in 0..5 {
            app.update();
        }

        let simulation = app.world().resource::<ParticleSimulation>();
        assert_eq!(simulation.emitter_sequence(EmitterId(9)), Some(0));
        assert_eq!(simulation.active_particle_count(), 0);
        assert_eq!(
            app.world()
                .resource::<ParticleDiagnostics>()
                .rejected_commands,
            0
        );
    }
}
