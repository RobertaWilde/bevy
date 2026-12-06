//! Standalone performance probe for the 100,000-particle frame budget.

#![allow(
    clippy::print_stdout,
    reason = "the performance example is a standalone command-line probe"
)]

use std::time::Instant;

use bevy_particle::{EmitterConfig, EmitterId, ParticleSimulation, ParticleSystemConfig};

fn main() {
    const PARTICLE_COUNT: usize = 100_000;
    const FRAME_COUNT: usize = 100;
    const DT: f32 = 1.0 / 60.0;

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
    simulation.advance_frame(DT).unwrap();
    simulation.take_recording();

    let mut samples = Vec::with_capacity(FRAME_COUNT);
    for _ in 0..FRAME_COUNT {
        let started = Instant::now();
        let stats = simulation.advance_frame(DT).unwrap();
        let elapsed = started.elapsed();
        simulation.take_recording();
        assert_eq!(stats.active_particles, PARTICLE_COUNT);
        assert_eq!(stats.recorded_particles, PARTICLE_COUNT);
        samples.push(elapsed.as_nanos());
    }

    samples.sort_unstable();
    let min = samples.first().copied().unwrap_or(0);
    let median = samples[samples.len() / 2];
    let p95 = samples[samples.len() * 95 / 100];
    let max = samples.last().copied().unwrap_or(0);

    println!("100,000 particles per frame (recording enabled):");
    println!("  min    {min:>8} ns ({:.3} ms)", min as f64 / 1_000_000.0);
    println!(
        "  median {median:>8} ns ({:.3} ms)",
        median as f64 / 1_000_000.0
    );
    println!("  p95    {p95:>8} ns ({:.3} ms)", p95 as f64 / 1_000_000.0);
    println!("  max    {max:>8} ns ({:.3} ms)", max as f64 / 1_000_000.0);
    assert!(max <= 3_000_000, "worst frame exceeded 3 ms");
}
