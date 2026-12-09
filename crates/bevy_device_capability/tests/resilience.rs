//! Acceptance: forged identifiers, tampered reports and timeouts never crash
//! the component and always degrade observably.

mod common;

use std::time::Duration;

use bevy_device_capability::{
    CapabilityClaim, DetectorConfig, DeviceTier, FakeSource, ProbeEvent, SourceError,
};
use common::*;

fn forged_flagship_model_fragment() -> bevy_device_capability::SignalFragment {
    let mut fragment = low_fragment();
    fragment.identity.as_mut().unwrap().model = Some("SM-S928B".to_owned()); // S24 Ultra
    fragment
}

#[test]
fn forged_high_end_model_on_low_hardware_does_not_promote() {
    let detector = detector_for(forged_flagship_model_fragment(), 16);
    let profile = detector.detect();

    assert_eq!(profile.tier, DeviceTier::Low, "profile: {profile:#?}");
    assert!(profile
        .flags
        .contains(bevy_device_capability::ProfileFlags::FORGERY_SUSPECTED));
    assert_eq!(detector.stats().forgery_detections, 1);
    assert!(detector
        .recent_events()
        .iter()
        .any(|e| matches!(e, ProbeEvent::ForgeryDetected { .. })));
}

#[test]
fn tampered_high_gpu_report_is_rejected_and_capped() {
    let mut fragment = low_fragment();
    fragment.gpu = Some(bevy_device_capability::GpuInfo::new("Adreno (TM) 740"));
    let detector = detector_for(fragment, 16);
    let profile = detector.detect();

    assert_eq!(profile.tier, DeviceTier::Low);
    assert!(profile
        .flags
        .contains(bevy_device_capability::ProfileFlags::TAMPERED_REPORT));
    assert!(profile
        .flags
        .contains(bevy_device_capability::ProfileFlags::CONSERVATIVE_VETO));
}

#[test]
fn tampered_capability_claims_with_impossible_values_are_safe() {
    let mut fragment = low_fragment();
    let mut claim = CapabilityClaim::new("vendor-capability-service");
    claim.claimed_tier = Some(DeviceTier::High);
    claim.performance_score = Some(u32::MAX);
    claim.cpu_cores = Some(1_024);
    claim.memory_bytes = Some(u64::MAX);
    claim.max_texture_dimension = Some(2_000_000);
    claim.gpu_name = Some("Mali-G720".to_owned());
    fragment.claims.push(claim);

    let detector = detector_for(fragment, 16);
    // Must not panic, must not promote.
    let profile = detector.detect();
    assert_eq!(profile.tier, DeviceTier::Low, "profile: {profile:#?}");
    assert!(detector.stats().rejected_signals >= 4);
    assert!(detector.stats().tampered_reports >= 1);
    assert!(detector
        .recent_events()
        .iter()
        .any(|e| matches!(e, ProbeEvent::TamperedReport { .. })));
    assert!(detector
        .recent_events()
        .iter()
        .any(|e| matches!(e, ProbeEvent::SignalRejected { .. })));
}

#[test]
fn all_sources_timing_out_degrades_to_unknown_within_deadline() {
    let slow = FakeSource::delayed(
        "slow-property-service",
        missing_fragment(),
        Duration::from_millis(200),
    );
    let detector = bevy_device_capability::DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(slow)
            .with_source_timeout(Duration::from_millis(10))
            .with_overall_timeout(Duration::from_millis(60))
            .with_cache_capacity(8),
    );

    let started = std::time::Instant::now();
    let profile = detector.detect();
    let elapsed = started.elapsed();

    assert_eq!(profile.tier, DeviceTier::Unknown);
    assert!(elapsed < Duration::from_millis(500), "took {elapsed:?}");
    assert_eq!(detector.stats().source_timeouts, 1);
    assert!(profile
        .flags
        .contains(bevy_device_capability::ProfileFlags::DEGRADED_SOURCES));
    assert!(detector
        .recent_events()
        .iter()
        .any(|e| matches!(e, ProbeEvent::SourceTimeout { source, .. } if source == "slow-property-service")));
}

#[test]
fn one_timeout_does_not_block_classification_from_healthy_source() {
    let healthy = FakeSource::ok("healthy-cpu", low_fragment());
    let slow = FakeSource::delayed("slow-gpu-query", low_fragment(), Duration::from_millis(200));
    let detector = bevy_device_capability::DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(healthy)
            .with_source(slow)
            .with_source_timeout(Duration::from_millis(10))
            .with_overall_timeout(Duration::from_millis(80))
            .with_cache_capacity(8),
    );

    let profile = detector.detect();
    assert_eq!(profile.tier, DeviceTier::Low, "profile: {profile:#?}");
    assert!(profile
        .flags
        .contains(bevy_device_capability::ProfileFlags::DEGRADED_SOURCES));
    assert_eq!(detector.stats().source_timeouts, 1);
    // The healthy source's evidence still produced the decision.
    assert_eq!(detector.stats().low_decisions, 1);
}

#[test]
fn panicking_source_is_caught_and_observed() {
    let panicky = FakeSource::panicking("exploding-source");
    let healthy = FakeSource::ok("healthy", high_fragment());
    let detector = bevy_device_capability::DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(panicky)
            .with_source(healthy)
            .with_cache_capacity(8),
    );

    let profile = detector.detect();
    assert_eq!(profile.tier, DeviceTier::High);
    assert_eq!(detector.stats().source_panics, 1);
    assert!(detector.recent_events().iter().any(
        |e| matches!(e, ProbeEvent::SourcePanicked { source } if source == "exploding-source")
    ));
}

#[test]
fn erroring_source_is_reported_but_probe_succeeds() {
    let broken = FakeSource::error(
        "broken-source",
        SourceError::Unavailable("service missing".into()),
    );
    let detector = bevy_device_capability::DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(broken)
            .with_source(FakeSource::ok("ok", mid_fragment()))
            .with_cache_capacity(8),
    );

    let profile = detector.detect();
    assert_eq!(profile.tier, DeviceTier::Mid);
    assert_eq!(detector.stats().source_failures, 1);
    assert!(detector.recent_events().iter().any(
        |e| matches!(e, ProbeEvent::SourceFailed { source, .. } if source == "broken-source")
    ));
}

#[test]
fn adversarial_text_does_not_cause_panic_or_growth() {
    let mut fragment = low_fragment();
    fragment.identity.as_mut().unwrap().model =
        Some("A".repeat(10_000) + "\u{0000}\n\t" + &"SM-S928B".repeat(100));
    let mut claim = CapabilityClaim::new("x".repeat(5_000));
    claim.gpu_name = Some("Adreno 740".repeat(500));
    fragment.claims.push(claim);
    // Push far more claims than the cap.
    for i in 0..100 {
        fragment.claims.push(CapabilityClaim::new(format!("c{i}")));
    }

    let detector = detector_for(fragment, 4);
    let profile = detector.detect();
    assert_eq!(profile.tier, DeviceTier::Low);
    assert!(detector.cache_len() <= 4);
    // Event ring is bounded too.
    assert!(
        detector.event_log().recent().len() <= bevy_device_capability::DEFAULT_EVENT_RING_CAPACITY
    );
}
