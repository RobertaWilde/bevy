//! Boundary and replay-consistency coverage for deterministic particles.

extern crate alloc;

use alloc::collections::BTreeSet;

use bevy_particle::{
    derive_particle_seed, EmitterConfig, EmitterId, ParticleCommand, ParticleError, ParticleKey,
    ParticleScript, ParticleSimulation, ParticleStatus, ParticleSystemConfig, ParticleTraceRecord,
    ReplaySession,
};

const DT: f32 = 1.0 / 60.0;

fn config(id: u64, seed: u64) -> EmitterConfig {
    EmitterConfig::new(EmitterId(id), seed)
        .with_position([1.0, 2.0, 3.0])
        .with_speed_range(1.0, 2.0)
        .with_lifetime_range(10.0, 20.0)
        .with_motion(-1.5, 0.1, 1.0)
}

fn assert_script_replays(script: ParticleScript, expected_particles: usize) {
    let session = ReplaySession::record(script).expect("recording script should succeed");
    let report = session
        .replay()
        .expect("replay must match recording particle by particle");
    assert!(report.frames_compared >= 1);
    assert_eq!(
        report.particles_compared,
        expected_particles * report.frames_compared,
        "every recorded particle must be compared in every frame"
    );
}

#[test]
fn seed_zero_is_deterministic_and_uses_emitter_index_derivation() {
    let mut simulation = ParticleSimulation::new(ParticleSystemConfig::default()).with_recording();
    simulation.add_emitter(config(0, 0)).unwrap();
    simulation.emit_burst(EmitterId(0), 12).unwrap();
    simulation.advance_frame(DT).unwrap();

    let frame = &simulation.recording().frames()[0];
    let first = &frame.records[0];
    let expected_seed = derive_particle_seed(0, 0, 0);

    assert_eq!(first.emitter, EmitterId(0));
    assert_eq!(first.emitter_seed, 0);
    assert_eq!(first.particle_index, 0);
    assert_eq!(first.seed, expected_seed);
    assert_ne!(
        first.seed, 0,
        "seed zero must not collapse to a degenerate RNG seed"
    );

    let seeds: BTreeSet<u64> = frame.records.iter().map(|record| record.seed).collect();
    assert_eq!(
        seeds.len(),
        12,
        "each sequence number must derive a distinct subseed"
    );

    let mut script = ParticleScript::new();
    script.push(ParticleCommand::AddEmitter(config(0, 0)));
    script.push(ParticleCommand::EmitBurst {
        emitter: EmitterId(0),
        count: 12,
    });
    script.push(ParticleCommand::Advance { dt_seconds: DT });
    assert_script_replays(script, 12);
}

#[test]
fn multiple_emissions_in_one_frame_receive_contiguous_sequence_numbers() {
    let mut simulation = ParticleSimulation::new(ParticleSystemConfig::default()).with_recording();
    simulation.add_emitter(config(1, 10)).unwrap();

    simulation.emit_burst(EmitterId(1), 3).unwrap();
    simulation.emit_burst(EmitterId(1), 4).unwrap();
    assert_eq!(simulation.emitter_sequence(EmitterId(1)), Some(7));

    simulation.advance_frame(DT).unwrap();
    let records = &simulation.recording().frames()[0].records;
    let indices: Vec<u64> = records.iter().map(|record| record.particle_index).collect();
    assert_eq!(indices, vec![0, 1, 2, 3, 4, 5, 6]);

    let keys: BTreeSet<ParticleKey> = records.iter().map(ParticleTraceRecord::key).collect();
    assert_eq!(keys.len(), 7);

    let mut script = ParticleScript::new();
    script.push(ParticleCommand::AddEmitter(config(1, 10)));
    script.push(ParticleCommand::EmitBurst {
        emitter: EmitterId(1),
        count: 3,
    });
    script.push(ParticleCommand::EmitBurst {
        emitter: EmitterId(1),
        count: 4,
    });
    script.push(ParticleCommand::Advance { dt_seconds: DT });
    assert_script_replays(script, 7);
}

#[test]
fn early_destroyed_particle_is_recorded_as_tombstone_and_compared() {
    let emitter_id = EmitterId(3);
    let emitter_seed = 99;
    let destroyed_key = ParticleKey::derived(emitter_id, emitter_seed, 2);

    let mut simulation = ParticleSimulation::new(ParticleSystemConfig::default()).with_recording();
    simulation.add_emitter(config(3, emitter_seed)).unwrap();
    simulation.emit_burst(emitter_id, 10).unwrap();
    simulation.despawn_particle(destroyed_key).unwrap();

    let stats = simulation.advance_frame(DT).unwrap();
    assert_eq!(stats.recorded_particles, 10);
    assert_eq!(stats.active_particles, 9);
    assert!(simulation.particle(&destroyed_key).is_none());

    let frame = &simulation.recording().frames()[0];
    let destroyed_record = frame
        .records
        .iter()
        .find(|record| record.particle_index == 2)
        .expect("destroyed particle must still have a structural record");
    assert_eq!(destroyed_record.key(), destroyed_key);
    assert_eq!(destroyed_record.state.status, ParticleStatus::Despawned);

    let mut replay_script = ParticleScript::new();
    replay_script.push(ParticleCommand::AddEmitter(config(3, emitter_seed)));
    replay_script.push(ParticleCommand::EmitBurst {
        emitter: emitter_id,
        count: 10,
    });
    replay_script.push(ParticleCommand::Despawn(destroyed_key));
    replay_script.push(ParticleCommand::Advance { dt_seconds: DT });
    assert_script_replays(replay_script, 10);

    let mut divergent_script = ParticleScript::new();
    divergent_script.push(ParticleCommand::AddEmitter(config(3, emitter_seed)));
    divergent_script.push(ParticleCommand::EmitBurst {
        emitter: emitter_id,
        count: 10,
    });
    divergent_script.push(ParticleCommand::Advance { dt_seconds: DT });
    let divergent_log = divergent_script.run().unwrap();
    let mismatch = simulation
        .recording()
        .verify_matches(&divergent_log)
        .unwrap_err();
    assert_eq!(mismatch.key, Some(destroyed_key));
    assert_eq!(
        mismatch.kind,
        bevy_particle::ReplayMismatchKind::StateMismatch
    );
}

#[test]
fn paused_emitter_blocks_emission_and_resume_continues_sequence() {
    let emitter_id = EmitterId(4);
    let paused_config = EmitterConfig::new(emitter_id, 0)
        .with_emission_rate(100.0)
        .with_lifetime_range(100.0, 100.0)
        .with_paused(true);

    let mut simulation = ParticleSimulation::new(ParticleSystemConfig::default()).with_recording();
    simulation.add_emitter(paused_config).unwrap();

    for _ in 0..10 {
        simulation.advance_frame(0.01).unwrap();
    }
    assert_eq!(simulation.emitter_sequence(emitter_id), Some(0));
    assert_eq!(simulation.active_particle_count(), 0);
    assert_eq!(
        simulation.emit_burst(emitter_id, 1),
        Err(ParticleError::EmitterPaused(emitter_id))
    );
    assert_eq!(simulation.emitter_sequence(emitter_id), Some(0));

    simulation.set_emitter_paused(emitter_id, false).unwrap();
    simulation.advance_frame(0.01).unwrap();
    assert_eq!(simulation.emitter_sequence(emitter_id), Some(1));
    assert_eq!(simulation.active_particle_count(), 1);

    simulation.set_emitter_paused(emitter_id, true).unwrap();
    let active_before_pause_frame = simulation.active_particle_count();
    simulation.advance_frame(0.01).unwrap();
    assert_eq!(simulation.emitter_sequence(emitter_id), Some(1));
    assert_eq!(
        simulation.active_particle_count(),
        active_before_pause_frame,
        "pausing an emitter must not freeze already-spawned particles"
    );

    let mut script = ParticleScript::new();
    script.push(ParticleCommand::AddEmitter(
        config(4, 0)
            .with_emission_rate(0.0)
            .with_lifetime_range(100.0, 100.0),
    ));
    script.push(ParticleCommand::EmitBurst {
        emitter: emitter_id,
        count: 2,
    });
    script.push(ParticleCommand::Advance { dt_seconds: DT });
    script.push(ParticleCommand::SetPaused {
        emitter: emitter_id,
        paused: true,
    });
    for _ in 0..3 {
        script.push(ParticleCommand::Advance { dt_seconds: DT });
    }
    script.push(ParticleCommand::SetPaused {
        emitter: emitter_id,
        paused: false,
    });
    script.push(ParticleCommand::Advance { dt_seconds: DT });
    assert_script_replays(script, 2);
}

#[test]
fn replay_checker_detects_changed_position() {
    let mut expected = ParticleSimulation::default().with_recording();
    expected.add_emitter(config(5, 7)).unwrap();
    expected.emit_burst(EmitterId(5), 1).unwrap();
    expected.advance_frame(DT).unwrap();

    let mut actual = ParticleSimulation::default().with_recording();
    actual.add_emitter(config(5, 7)).unwrap();
    actual.emit_burst(EmitterId(5), 1).unwrap();
    actual.advance_frame(DT * 1.1).unwrap();

    let mismatch = expected
        .recording()
        .verify_matches(actual.recording())
        .unwrap_err();
    assert_eq!(
        mismatch.kind,
        bevy_particle::ReplayMismatchKind::StateMismatch
    );
    assert_eq!(mismatch.frame, 1);
    assert!(mismatch.expected_state.is_some());
    assert!(mismatch.actual_state.is_some());
}
