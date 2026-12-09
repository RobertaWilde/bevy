//! Acceptance: the four device classes produce conclusions matching reality.

mod common;

use bevy_device_capability::{DeviceTier, ProbeEvent, QualityLevel, QualityProfile};
use common::*;

#[test]
fn low_end_device_is_classified_low_and_gets_low_quality() {
    let detector = detector_for(low_fragment(), 16);
    let profile = detector.detect();

    assert_eq!(profile.tier, DeviceTier::Low, "profile: {profile:#?}");
    assert_eq!(profile.quality, QualityLevel::Low);
    assert!(profile.score <= bevy_device_capability::evaluate::LOW_SCORE_MAX);
    assert!(
        profile.confidence >= 90,
        "confidence={}",
        profile.confidence
    );

    let quality = QualityProfile::for_tier(profile.tier);
    assert!(!quality.shadows_enabled);
    assert_eq!(quality.msaa_samples, 1);
    assert!(quality.texture_resolution_scale <= 0.6);

    let events = detector.recent_events();
    assert!(events.iter().any(|e| matches!(
        e,
        ProbeEvent::DecisionMade {
            tier: DeviceTier::Low,
            ..
        }
    )));
    assert_eq!(detector.stats().low_decisions, 1);
}

#[test]
fn mid_end_device_is_classified_mid() {
    let detector = detector_for(mid_fragment(), 16);
    let profile = detector.detect();

    assert_eq!(profile.tier, DeviceTier::Mid, "profile: {profile:#?}");
    assert_eq!(profile.quality, QualityLevel::Medium);
    assert!(
        bevy_device_capability::evaluate::LOW_SCORE_MAX < profile.score
            && profile.score <= bevy_device_capability::evaluate::MID_SCORE_MAX
    );
    assert!(QualityProfile::for_tier(profile.tier).shadows_enabled);
}

#[test]
fn high_end_device_is_classified_high() {
    let detector = detector_for(high_fragment(), 16);
    let profile = detector.detect();

    assert_eq!(profile.tier, DeviceTier::High, "profile: {profile:#?}");
    assert_eq!(profile.quality, QualityLevel::High);
    assert!(profile.score > bevy_device_capability::evaluate::MID_SCORE_MAX);
    let quality = QualityProfile::for_tier(profile.tier);
    assert!(quality.bloom_enabled && quality.screen_space_reflections);
    assert_eq!(quality.msaa_samples, 4);
}

#[test]
fn missing_information_is_first_class_unknown_with_conservative_quality() {
    let detector = detector_for(missing_fragment(), 16);
    let profile = detector.detect();

    assert_eq!(profile.tier, DeviceTier::Unknown, "profile: {profile:#?}");
    // The startup flow must never auto-enable high graphics on missing data.
    assert_eq!(profile.quality, QualityLevel::Low);
    assert_eq!(profile.confidence, 0);
    assert!(profile.is_unknown());

    let quality = QualityProfile::for_tier(profile.tier);
    assert_eq!(quality.level, QualityLevel::Low);
    assert!(!quality.shadows_enabled);

    let events = detector.recent_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, ProbeEvent::FallbackUnknown { .. })));
    assert_eq!(detector.stats().unknown_decisions, 1);
}

#[test]
fn direct_evaluate_matches_detector_for_all_classes() {
    for (signals, expected) in [
        (low_signals(), DeviceTier::Low),
        (mid_signals(), DeviceTier::Mid),
        (high_signals(), DeviceTier::High),
        (missing_signals(), DeviceTier::Unknown),
    ] {
        let profile = bevy_device_capability::evaluate(&signals);
        assert_eq!(profile.tier, expected, "signals: {signals:?}");
    }
}

#[test]
fn repeated_detection_of_same_device_is_identical() {
    let detector = detector_for(low_fragment(), 16);
    let first = detector.detect();
    for _ in 0..50 {
        let again = detector.detect();
        assert_eq!(first, again);
    }
}
