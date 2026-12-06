# `bevy_particle`

Deterministic particle simulation and per-particle replay verification for Bevy.

## Deterministic identity

Every particle has a stable key:

```text
(emitter id, emitter base seed, emitter-local sequence number)
```

The per-particle subseed is derived with an integer-only domain-separated mixer. Seed `0` is
valid and does not collapse to a degenerate RNG stream. Each particle uses a fixed
`SplitMix64` draw sequence, so emission order, ECS query order, wall-clock time, and global RNG
state cannot change the result.

## Recording and replay

Each frame stores `ParticleTraceRecord` values with the required
`emitter - seed - particle index - state` structure. `ReplayLog::verify_matches` indexes records
by the full particle key and compares exact state bits for every particle in every frame.

```rust
use bevy_particle::{
    EmitterConfig, EmitterId, ParticleCommand, ParticleScript, ReplaySession,
};

let mut script = ParticleScript::new();
script.push(ParticleCommand::AddEmitter(EmitterConfig::new(EmitterId(1), 0)));
script.push(ParticleCommand::EmitBurst {
    emitter: EmitterId(1),
    count: 128,
});
script.push(ParticleCommand::Advance { dt_seconds: 1.0 / 60.0 });

let session = ReplaySession::record(script).unwrap();
let report = session.replay().unwrap();
assert_eq!(report.particles_compared, 128);
```

For Bevy ECS integration, add `ParticleReplayPlugin` and send `ParticleCommandMessage` values,
or spawn a `ParticleEmitter` component and insert `ParticleEmitterPaused` to pause it.

## Boundary coverage

The integration tests cover:

- emitter and base seed both equal to zero;
- multiple bursts emitted in the same frame with contiguous sequence numbers;
- particles explicitly destroyed early and recorded as `Despawned` tombstones;
- paused emitters blocking emission and resuming the same sequence;
- mismatch detection for missing, extra, duplicated, and state-divergent particles.

## Performance

The release test `one_hundred_thousand_particle_frame_advances_within_three_milliseconds`
advances 100,000 particles with recording enabled and enforces a worst-case frame budget of
`3 ms`. The `particle_perf` example reports min, median, p95, and max timings.

## License

Licensed under either of Apache License, Version 2.0 or MIT license at your option.
