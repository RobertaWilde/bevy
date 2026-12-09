//! Compares the new detector against the legacy implementation shape.
//!
//! The legacy path represents the pre-fix startup logic: one model-string read
//! plus a tiny substring table, defaulting unknown models to high. The new path
//! runs the full deterministic fusion (and, via the detector, bounded source
//! execution + cache/single-flight).
//!
//! Run with:
//! `cargo run -p bevy_device_capability --example perf_compare --release`

#![allow(
    clippy::print_stdout,
    reason = "runnable examples and benchmarks intentionally print reports"
)]

extern crate alloc;

use std::time::{Duration, Instant};

use bevy_device_capability::{
    evaluate, CpuInfo, DetectorConfig, DeviceIdentity, DeviceSignals, DeviceTier, GpuInfo,
    MemoryInfo,
};

fn legacy_classify(model: &str) -> DeviceTier {
    let normalized = model.to_ascii_lowercase();
    // The pre-fix implementation only recognized a handful of low-end markers
    // and optimistically defaulted everything else (including forged flagship
    // strings) to high.
    if ["redmi 7a", "msm8917", "sm-a0"]
        .iter()
        .any(|marker| normalized.contains(marker))
    {
        DeviceTier::Low
    } else {
        DeviceTier::High
    }
}

fn low_signals() -> DeviceSignals {
    let mut signals = DeviceSignals::empty();
    signals.identity = DeviceIdentity {
        model: Some("Redmi 7A".into()),
        board: Some("msm8917".into()),
        abi: Some("armv7l".into()),
        ..DeviceIdentity::default()
    };
    signals.cpu = CpuInfo {
        logical_cores: Some(4),
        max_freq_mhz: Some(1400),
        part: Some("Cortex-A53".into()),
    };
    signals.memory = MemoryInfo {
        total_bytes: Some(2 * 1024 * 1024 * 1024),
        available_bytes: None,
    };
    signals.gpu = Some(GpuInfo::new("Adreno (TM) 308"));
    signals
}

fn bench<F: FnMut()>(name: &str, iterations: usize, mut f: F) -> f64 {
    for _ in 0..iterations / 10 {
        f();
    }
    let start = Instant::now();
    for _ in 0..iterations {
        f();
    }
    let per_iter = start.elapsed().as_nanos() as f64 / iterations as f64;
    println!("{name:<46} {per_iter:10.1} ns/iter");
    per_iter
}

fn main() {
    let signals = low_signals();
    let model = signals.identity.model.clone().unwrap();

    println!("Pure classification over identical already-collected signals:");
    let legacy_ns = bench("legacy model-only classify", 200_000, || {
        std::hint::black_box(legacy_classify(&model));
    });
    let new_ns = bench("new deterministic evaluate()", 200_000, || {
        std::hint::black_box(evaluate(&signals));
    });
    println!("pure-core ratio (new/legacy): {:.2}x\n", new_ns / legacy_ns);

    println!("End-to-end cold probe with 10 ms simulated platform I/O:");
    let io_cost = Duration::from_millis(10);
    let legacy_total = {
        let start = Instant::now();
        for _ in 0..20 {
            std::thread::sleep(io_cost);
            std::hint::black_box(legacy_classify("Redmi 7A"));
        }
        start.elapsed()
    };

    // Register an in-memory source that pays the same I/O cost.
    struct IoSource {
        cost: Duration,
    }
    impl bevy_device_capability::ProbeSource for IoSource {
        fn name(&self) -> &str {
            "io"
        }
        fn collect(
            &self,
        ) -> Result<bevy_device_capability::SignalFragment, bevy_device_capability::SourceError>
        {
            std::thread::sleep(self.cost);
            let signals = low_signals();
            Ok(bevy_device_capability::SignalFragment {
                identity: Some(signals.identity),
                cpu: Some(signals.cpu),
                memory: Some(signals.memory),
                gpu: signals.gpu,
                ..bevy_device_capability::SignalFragment::default()
            })
        }
    }
    let detector = bevy_device_capability::DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(alloc::sync::Arc::new(IoSource { cost: io_cost }))
            .with_cache_capacity(256),
    );
    let new_total = {
        let start = Instant::now();
        for index in 0..20 {
            let profile = detector.detect_with_key(&format!("bench-{index}"));
            std::hint::black_box(profile);
        }
        start.elapsed()
    };
    let ratio = new_total.as_secs_f64() / legacy_total.as_secs_f64();
    println!(
        "legacy 20 probes: {legacy_total:?}; new 20 cold probes: {new_total:?}; ratio: {ratio:.3}x (budget 1.10)"
    );
    assert!(ratio <= 1.10, "performance budget exceeded: {ratio:.3}");
    println!("\nOK: probe latency stays within the 1.1x budget.");
}
