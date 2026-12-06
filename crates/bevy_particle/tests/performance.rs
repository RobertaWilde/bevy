//! Release-only performance gate for 100,000 particles in one frame.

#![cfg(not(debug_assertions))]

use std::time::{Duration, Instant};

use bevy_particle::{EmitterConfig, EmitterId, ParticleSimulation, ParticleSystemConfig};

#[test]
fn one_hundred_thousand_particle_frame_advances_within_three_milliseconds() {
    const PARTICLE_COUNT: usize = 100_000;
    const WARMUP_FRAMES: usize = 5;
    const MEASURED_FRAMES: usize = 20;
    const BUDGET: Duration = Duration::from_millis(3);

    let mut simulation = ParticleSimulation::new(ParticleSystemConfig::with_capacity_hints(
        PARTICLE_COUNT,
        PARTICLE_COUNT,
    ))
    .with_recording();

    let emitter = EmitterConfig::new(EmitterId(1), 0x51a7_2026_1207_u64)
        .with_speed_range(0.5, 2.0)
        .with_lifetime_range(10_000.0, 20_000.0)
        .with_motion(0.0, 0.0, 1.0);
    simulation.add_emitter(emitter).unwrap();
    simulation.emit_burst(EmitterId(1), PARTICLE_COUNT).unwrap();

    // Warm the allocator and deterministic code paths before measuring the gate.
    for _ in 0..WARMUP_FRAMES {
        simulation.advance_frame(1.0 / 60.0).unwrap();
        simulation.take_recording();
    }

    let mut worst = Duration::ZERO;
    for _ in 0..MEASURED_FRAMES {
        let started = Instant::now();
        let stats = simulation.advance_frame(1.0 / 60.0).unwrap();
        let elapsed = started.elapsed();
        simulation.take_recording();

        assert_eq!(stats.active_particles, PARTICLE_COUNT);
        assert_eq!(stats.recorded_particles, PARTICLE_COUNT);
        worst = worst.max(elapsed);
    }

    assert!(
        worst <= BUDGET,
        "worst measured 100,000-particle frame took {worst:?}, exceeding the 3 ms budget"
    );
}
