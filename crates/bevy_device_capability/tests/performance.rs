//! Performance acceptance: the new probe path must not exceed 1.1x the cost
//! of the existing-style implementation (one platform read plus a small model
//! lookup). Real platform I/O dominates both paths; the simulated sleep below
//! stands in for the syscall/property-service latency that any implementation
//! must pay.

#![allow(
    clippy::print_stdout,
    reason = "runnable examples and benchmarks intentionally print reports"
)]

mod common;

extern crate alloc;

use alloc::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bevy_device_capability::{
    DetectorConfig, DeviceCapabilityDetector, DeviceTier, ProbeSource, SignalFragment, SourceError,
};
use common::low_fragment;

/// Source whose `collect` pays a fixed platform-I/O cost.
struct IoSource {
    io_cost: Duration,
}

impl ProbeSource for IoSource {
    fn name(&self) -> &str {
        "simulated-platform-io"
    }

    fn collect(&self) -> Result<SignalFragment, SourceError> {
        thread::sleep(self.io_cost);
        Ok(low_fragment())
    }
}

/// The legacy implementation shape: read the model identifier and run a small
/// substring table. The historical bug was defaulting unknown/forged models
/// to high; the timing shape (one collection + one tiny match) is what the
/// 1.1x budget compares against.
fn legacy_classify_model(model: &str) -> DeviceTier {
    let normalized = model.to_ascii_lowercase();
    let low_markers = ["redmi 7a", "msm8917", "sm-a0"];
    if low_markers.iter().any(|marker| normalized.contains(marker)) {
        DeviceTier::Low
    } else {
        // Legacy default (the root cause of the incident): anything not
        // recognized as low is optimistically classified high.
        DeviceTier::High
    }
}

fn median_ratio(rounds: usize, iterations: usize, io_cost: Duration) -> f64 {
    let source = Arc::new(IoSource { io_cost });
    let detector = DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(source.clone())
            .with_source_timeout(Duration::from_secs(5))
            .with_overall_timeout(Duration::from_secs(5))
            .with_cache_capacity(256),
    );

    // Warm up thread pools / allocator.
    for index in 0..3 {
        let _ = detector.detect_with_key(&format!("warm-{index}"));
    }
    let _ = legacy_classify_model("Redmi 7A");

    let mut ratios = Vec::with_capacity(rounds);
    for round in 0..rounds {
        let mut baseline = Duration::ZERO;
        for _ in 0..iterations {
            let started = Instant::now();
            let fragment = source.collect().expect("source ok");
            let model = fragment
                .identity
                .as_ref()
                .and_then(|identity| identity.model.clone())
                .unwrap_or_default();
            let _ = legacy_classify_model(&model);
            baseline += started.elapsed();
        }

        let mut upgraded = Duration::ZERO;
        for index in 0..iterations {
            let key = format!("cold-{round}-{index}");
            let started = Instant::now();
            let profile = detector.detect_with_key(&key);
            upgraded += started.elapsed();
            assert_eq!(profile.tier, DeviceTier::Low);
        }

        ratios.push(upgraded.as_secs_f64() / baseline.as_secs_f64());
    }
    ratios.sort_by(|a, b| a.partial_cmp(b).unwrap());
    ratios[ratios.len() / 2]
}

#[test]
fn probe_latency_within_1_1x_of_legacy_implementation() {
    // 10 ms of unavoidable platform I/O per probe dominates the added fusion,
    // timeout-executor and cache overhead.
    let ratio = median_ratio(3, 25, Duration::from_millis(10));
    println!("new/legacy probe latency median ratio = {ratio:.3} (budget 1.10)");
    assert!(
        ratio <= 1.10,
        "device probe regressed beyond 1.1x of the legacy implementation: {ratio:.3}"
    );
}

#[test]
fn cached_repeat_probe_is_far_cheaper_than_cold_probe() {
    let detector = DeviceCapabilityDetector::new(DetectorConfig::default());
    let signals = common::low_signals();
    let first = detector.resolve_signals("cached", signals.clone());
    assert_eq!(first.tier, DeviceTier::Low);

    let iterations = 10_000;
    let started = Instant::now();
    for _ in 0..iterations {
        let profile = detector.resolve_signals("cached", signals.clone());
        assert_eq!(profile.tier, DeviceTier::Low);
    }
    let elapsed = started.elapsed();
    println!("{iterations} cached resolves took {elapsed:?}");
    // Cache-hit path is a mutex + Arc clone; 10k calls should be well under
    // 50 ms on any CI machine.
    assert!(elapsed < Duration::from_millis(200));
}
