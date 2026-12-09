//! Demonstrates the startup-flow entry point on the current host and then
//! replays the incident scenario (forged flagship model on low-end hardware)
//! through the same public API.
//!
//! Run with:
//! `cargo run -p bevy_device_capability --example startup_detect`

#![allow(
    clippy::print_stdout,
    reason = "runnable examples and benchmarks intentionally print reports"
)]

use bevy_device_capability::{
    detect_startup, DetectorConfig, DeviceTier, FakeSource, ProbeEvent, SignalFragment,
};

fn print_report(title: &str, probe: &bevy_device_capability::StartupProbe) {
    println!("== {title} ==");
    println!(
        "tier={} quality={} score={} confidence={} flags=0x{:08x}",
        probe.profile.tier,
        probe.quality().level.as_str(),
        probe.profile.score,
        probe.profile.confidence,
        probe.profile.flags.bits(),
    );
    for reason in &probe.profile.reasons {
        println!("  reason: {reason:?}");
    }
    println!("stats: {:?}", probe.stats());
    let events = probe.events();
    println!("events ({} retained):", events.len());
    for event in events.iter().rev().take(8).rev() {
        println!("  {event:?}");
    }
    println!();
}

fn main() {
    // 1) Real platform probe for the machine running this example.
    let host = detect_startup(None);
    print_report("real host (platform collectors)", &host);

    // 2) The production incident, replayed with an injectable source:
    //    a low-end Snapdragon 425 phone whose marketing model is spoofed to a
    //    Galaxy S24 Ultra identifier.
    let low = SignalFragment {
        identity: Some(bevy_device_capability::DeviceIdentity {
            model: Some("SM-S928B".to_owned()), // forged high-end identifier
            manufacturer: Some("samsung".to_owned()),
            board: Some("msm8917".to_owned()), // real low-end platform
            hardware: Some("qcom".to_owned()),
            abi: Some("armv7l".to_owned()),
            ..Default::default()
        }),
        cpu: Some(bevy_device_capability::CpuInfo {
            logical_cores: Some(4),
            max_freq_mhz: Some(1400),
            part: Some("Cortex-A53".to_owned()),
        }),
        memory: Some(bevy_device_capability::MemoryInfo {
            total_bytes: Some(2 * 1024 * 1024 * 1024),
            available_bytes: None,
        }),
        gpu: Some(bevy_device_capability::GpuInfo::new("Adreno (TM) 308")),
        ..SignalFragment::default()
    };

    let source = FakeSource::ok("spoofed-device", low);
    let detector = bevy_device_capability::DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(source)
            .with_cache_capacity(16),
    );
    let profile = detector.detect();

    println!("== incident replay: forged SM-S928B on msm8917/Adreno 308 ==");
    println!(
        "conclusion: tier={} (expected low), quality={}, flags=0x{:08x}",
        profile.tier,
        profile.quality.as_str(),
        profile.flags.bits(),
    );
    assert_eq!(profile.tier, DeviceTier::Low);
    assert!(profile
        .flags
        .contains(bevy_device_capability::ProfileFlags::FORGERY_SUSPECTED));
    assert!(detector
        .recent_events()
        .iter()
        .any(|event| matches!(event, ProbeEvent::ForgeryDetected { .. })));
    println!("forgery was detected and the conservative low preset was selected.\n");

    // 3) Information missing: every source times out.
    let slow = FakeSource::delayed(
        "dead-property-service",
        SignalFragment::default(),
        std::time::Duration::from_millis(300),
    );
    let missing = bevy_device_capability::DeviceCapabilityDetector::new(
        DetectorConfig::default()
            .with_source(slow)
            .with_source_timeout(std::time::Duration::from_millis(10))
            .with_overall_timeout(std::time::Duration::from_millis(50)),
    );
    let missing_profile = missing.detect();
    println!(
        "== timeout/information-missing ==\nconclusion: tier={} (expected unknown), quality={}",
        missing_profile.tier,
        missing_profile.quality.as_str()
    );
    assert_eq!(missing_profile.tier, DeviceTier::Unknown);
}
