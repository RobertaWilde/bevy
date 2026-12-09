//! Acceptance: hard cache cap, single-flight coalescing and race-free,
//! jitter-free concurrent detection.

mod common;

extern crate alloc;

use alloc::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Barrier;
use std::thread;

use bevy_device_capability::{
    DetectorConfig, DeviceCapabilityDetector, DeviceTier, FakeSource, HARD_MAX_CACHE_CAPACITY,
};
use common::*;

#[test]
fn cache_capacity_is_a_hard_ceiling() {
    let detector = detector_for(low_fragment(), 8);
    assert_eq!(detector.cache_capacity(), 8);

    for index in 0..500 {
        let key = format!("forged-id-{index}");
        let profile = detector.resolve_signals(&key, low_signals());
        assert_eq!(profile.tier, DeviceTier::Low);
        assert!(
            detector.cache_len() <= 8,
            "cache grew to {}",
            detector.cache_len()
        );
    }
    assert_eq!(detector.cache_len(), 8);

    // The configured capacity itself is clamped to the global hard maximum.
    let huge =
        DeviceCapabilityDetector::new(DetectorConfig::default().with_cache_capacity(usize::MAX));
    assert_eq!(huge.cache_capacity(), HARD_MAX_CACHE_CAPACITY);
    for index in 0..10_000 {
        huge.resolve_signals(&format!("k{index}"), missing_signals());
        assert!(huge.cache_len() <= HARD_MAX_CACHE_CAPACITY);
    }
    assert_eq!(huge.cache_len(), HARD_MAX_CACHE_CAPACITY);
}

#[test]
fn same_key_returns_same_shared_profile_and_counts_hit() {
    let detector = detector_for(mid_fragment(), 16);
    let first = detector.resolve_signals("device-42", mid_signals());
    let second = detector.resolve_signals("device-42", mid_signals());

    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(first, second);
    assert_eq!(detector.stats().cache_hits, 1);
    assert_eq!(detector.stats().cache_misses, 1);
}

#[test]
fn concurrent_resolves_across_four_classes_never_jitter() {
    let detector = Arc::new(DeviceCapabilityDetector::new(
        DetectorConfig::default().with_cache_capacity(64),
    ));
    let keys = ["low", "mid", "high", "unknown"];
    let signals = [
        low_signals(),
        mid_signals(),
        high_signals(),
        missing_signals(),
    ];
    let expected = [
        DeviceTier::Low,
        DeviceTier::Mid,
        DeviceTier::High,
        DeviceTier::Unknown,
    ];

    let threads: Vec<_> = (0..16)
        .map(|thread_index| {
            let detector = detector.clone();
            let signals = signals.clone();
            thread::spawn(move || {
                for iteration in 0..200 {
                    let class_index = (thread_index + iteration) % keys.len();
                    let key = keys[class_index];
                    let profile = detector.resolve_signals(key, signals[class_index].clone());
                    assert_eq!(
                        profile.tier, expected[class_index],
                        "jitter on key {key} at iter {iteration}"
                    );
                    // Every read of the same key must be value-identical.
                    let again = detector.resolve_signals(key, signals[class_index].clone());
                    assert_eq!(profile, again);
                }
            })
        })
        .collect();

    for handle in threads {
        handle.join().expect("worker thread panicked");
    }

    assert!(detector.cache_len() <= 64);
    // Exactly four distinct conclusions were produced.
    let stats = detector.stats();
    assert_eq!(stats.cache_misses, 4);
    assert_eq!(
        stats.low_decisions + stats.mid_decisions + stats.high_decisions + stats.unknown_decisions,
        4
    );
}

#[test]
fn concurrent_startup_detect_is_single_flight_and_stable() {
    let source = FakeSource::ok("only-source", low_fragment());
    let call_count = source.clone();
    let detector = Arc::new(DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(source)
            .with_cache_capacity(16),
    ));

    let barrier = Arc::new(Barrier::new(16));
    let threads: Vec<_> = (0..16)
        .map(|_| {
            let detector = detector.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                let profile = detector.detect();
                assert_eq!(profile.tier, DeviceTier::Low);
                profile
            })
        })
        .collect();

    let mut results = Vec::new();
    for handle in threads {
        results.push(handle.join().expect("worker panicked"));
    }

    // All threads share one cached Arc conclusion.
    let first = &results[0];
    for profile in &results[1..] {
        assert!(Arc::ptr_eq(first, profile));
    }
    // Single-flight: the source was collected exactly once despite 16 racers.
    assert_eq!(call_count.call_count(), 1);
}

#[test]
fn concurrent_distinct_forged_keys_stay_bounded_and_consistent() {
    let detector = Arc::new(DeviceCapabilityDetector::new(
        DetectorConfig::default().with_cache_capacity(16),
    ));
    let counter = Arc::new(AtomicUsize::new(0));

    let threads: Vec<_> = (0..8)
        .map(|thread_index| {
            let detector = detector.clone();
            let counter = counter.clone();
            thread::spawn(move || {
                for iteration in 0..100 {
                    // Each thread churns through unique forged identities.
                    let id = counter.fetch_add(1, Ordering::Relaxed);
                    let key = format!("forged-{thread_index}-{iteration}-{id}");
                    let profile = detector.resolve_signals(&key, low_signals());
                    assert_eq!(profile.tier, DeviceTier::Low);
                    assert!(detector.cache_len() <= 16);
                }
            })
        })
        .collect();

    for handle in threads {
        handle.join().expect("worker panicked");
    }
    assert_eq!(detector.cache_len(), 16);
}
