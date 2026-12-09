# bevy_device_capability

A resilient device-capability detection component for the Bevy startup flow.

A single game build must not classify a low-end phone as high-end because a
spoofed marketing model or a tampered capability report claims a flagship
device; that mistake auto-selects high graphics and can drop the frame rate to
~10 fps. This crate fuses independent evidence channels, validates and
cross-checks every report, bounds probe latency and cache growth, and is safe
to call from multiple threads.

## Four conclusions

[`DeviceTier`] has exactly four classes, and the evaluator is a pure,
deterministic function of the collected signals:

- `Low` — entry-level/legacy hardware; selects the conservative low quality
  preset (shadows off, MSAA off, 0.5 render scale, 30 fps cap).
- `Mid` — mainstream hardware; medium preset.
- `High` — flagship/desktop hardware; full preset.
- `Unknown` — no trustworthy evidence (sources missing or timing out); maps to
  the low preset with a visible degraded flag, never to high.

The canonical fixtures for all four classes live in
`tests/classification.rs` and `tests/common/mod.rs`.

## Startup integration

One call before the first frame runs the platform collectors (Linux/Android
CPU, memory and identity via `std` only) with bounded timeouts:

```rust
use bevy_device_capability::detect_startup;

let probe = detect_startup(None); // pass Some(gpu) once the adapter is known
let quality = probe.quality();
// Map `quality` (texture scale, MSAA, shadows, ...) onto render settings.
println!("tier={} confidence={}", probe.profile.tier, probe.profile.confidence);
for event in probe.events() {
    // Observability: timeouts, rejections, forgery/tamper detections.
}
```

For Bevy `App` integration, enable the `bevy` feature and add the plugin:

```toml
[dependencies]
bevy_device_capability = { path = "../bevy_device_capability", features = ["bevy"] }
```

```rust,ignore
App::new()
    .add_plugins(DefaultPlugins)
    .add_plugins(bevy_device_capability::bevy::DeviceCapabilityPlugin::default())
    .run();
```

The plugin inserts [`bevy::DeviceCapability`] (the conclusion),
[`bevy::DeviceQuality`] (the recommended knobs) and
[`bevy::DeviceCapabilityDetectorHandle`] (for late GPU refinement).

When the graphics backend already has an adapter descriptor, feed it in as a
[`GpuInfo`] source or call
[`DeviceCapabilityDetector::resolve_signals`] with the merged signals.

## Adversarial behavior

- Forged identifiers (flagship model string on a low board/GPU) are detected
  by cross-channel consistency checks and neutralized by conservative vetoes;
  the marketing model and self-reported claims can never raise the tier alone.
- Tampered reports with impossible values (`u32::MAX` scores, 1024 cores,
  `u64::MAX` memory, huge strings/claim counts) are validated, clamped or
  rejected; input sizes and claim counts are hard-capped.
- Source timeouts are enforced per source and overall via worker threads with
  channel deadlines; source panics are caught. Every failure degrades to a
  lower tier or `Unknown` and emits structured [`ProbeEvent`]s plus atomic
  [`ProbeStats`] counters. The component never panics on hostile input.

## Bounded cache and concurrency

- The conclusion cache is an LRU with a hard ceiling
  ([`HARD_MAX_CACHE_CAPACITY`] = 256; default 64; requested capacity is
  clamped). A flood of distinct forged keys cannot grow memory unbounded.
- [`DeviceCapabilityDetector`] is `Send + Sync`; the cache is mutex-protected
  and each key uses a `OnceLock` single-flight slot, so concurrent callers
  coalesce onto one probe and receive the identical shared [`DeviceProfile`].
  The evaluator has no randomness or time dependence, so conclusions do not
  jitter.

## Performance budget

The cold probe's added fusion/validation overhead is in-memory microsecond
work on top of the same platform I/O any implementation pays; cached repeats
are a mutex + `Arc` clone. `tests/performance.rs` asserts the end-to-end cold
probe stays within `1.1x` of a legacy model-only baseline with dominant
simulated I/O (measured ratio ~1.03 on the reference machine), and
`examples/perf_compare.rs` prints the comparison.

## Testing

```sh
cargo test -p bevy_device_capability
cargo test -p bevy_device_capability --features bevy
cargo run -p bevy_device_capability --example startup_detect
cargo run -p bevy_device_capability --example perf_compare
```

The crate is `#![forbid(unsafe_code)]` and depends only on `std` (the Bevy
integration is optional and feature-gated).

License: MIT OR Apache-2.0.
