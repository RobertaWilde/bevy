//! Shared fixtures for the acceptance tests. These model the four device
//! classes from the task brief with realistic identifiers.

#![allow(
    dead_code,
    reason = "fixture helpers are shared by multiple test binaries"
)]

extern crate alloc;

use alloc::sync::Arc;

use bevy_device_capability::{
    CpuInfo, DeviceCapabilityDetector, DeviceIdentity, DeviceSignals, FakeSource, GpuInfo,
    MemoryInfo, SignalFragment,
};

/// Low-end reference device: a budget Snapdragon 425 phone (Redmi 7A class),
/// 4 cores / 2 GB RAM / Adreno 308.
pub fn low_fragment() -> SignalFragment {
    SignalFragment {
        identity: Some(DeviceIdentity {
            model: Some("Redmi 7A".to_owned()),
            manufacturer: Some("Xiaomi".to_owned()),
            brand: Some("Redmi".to_owned()),
            board: Some("msm8917".to_owned()),
            hardware: Some("qcom".to_owned()),
            abi: Some("armv7l".to_owned()),
            ..DeviceIdentity::default()
        }),
        cpu: Some(CpuInfo {
            logical_cores: Some(4),
            max_freq_mhz: Some(1400),
            part: Some("Cortex-A53".to_owned()),
        }),
        memory: Some(MemoryInfo {
            total_bytes: Some(2 * 1024 * 1024 * 1024),
            available_bytes: Some(800 * 1024 * 1024),
        }),
        gpu: Some(GpuInfo::new("Adreno (TM) 308")),
        ..SignalFragment::default()
    }
}

/// Mid-range reference device: Snapdragon 680 class (Redmi Note 11 class),
/// 8 cores / 6 GB RAM / Adreno 610.
pub fn mid_fragment() -> SignalFragment {
    SignalFragment {
        identity: Some(DeviceIdentity {
            model: Some("Redmi Note 11".to_owned()),
            manufacturer: Some("Xiaomi".to_owned()),
            brand: Some("Redmi".to_owned()),
            board: Some("sm6225".to_owned()),
            hardware: Some("qcom".to_owned()),
            abi: Some("arm64-v8a".to_owned()),
            ..DeviceIdentity::default()
        }),
        cpu: Some(CpuInfo {
            logical_cores: Some(8),
            max_freq_mhz: Some(2400),
            part: Some("Cortex-A76".to_owned()),
        }),
        memory: Some(MemoryInfo {
            total_bytes: Some(6 * 1024 * 1024 * 1024),
            available_bytes: Some(3 * 1024 * 1024 * 1024),
        }),
        gpu: Some(GpuInfo::new("Adreno 610")),
        ..SignalFragment::default()
    }
}

/// High-end reference device: Galaxy S23 Ultra class, Snapdragon 8 Gen 2,
/// 8 cores / 12 GB RAM / Adreno 740.
pub fn high_fragment() -> SignalFragment {
    SignalFragment {
        identity: Some(DeviceIdentity {
            model: Some("SM-S918B".to_owned()),
            manufacturer: Some("samsung".to_owned()),
            brand: Some("samsung".to_owned()),
            board: Some("sm8550".to_owned()),
            hardware: Some("qcom".to_owned()),
            abi: Some("arm64-v8a".to_owned()),
            ..DeviceIdentity::default()
        }),
        cpu: Some(CpuInfo {
            logical_cores: Some(8),
            max_freq_mhz: Some(3360),
            part: Some("Cortex-X3".to_owned()),
        }),
        memory: Some(MemoryInfo {
            total_bytes: Some(12 * 1024 * 1024 * 1024),
            available_bytes: Some(8 * 1024 * 1024 * 1024),
        }),
        gpu: Some(GpuInfo::new("Adreno (TM) 740")),
        ..SignalFragment::default()
    }
}

/// Information-missing reference: every source returns no data.
pub fn missing_fragment() -> SignalFragment {
    SignalFragment::default()
}

pub fn low_signals() -> DeviceSignals {
    fragment_to_signals(low_fragment())
}

pub fn mid_signals() -> DeviceSignals {
    fragment_to_signals(mid_fragment())
}

pub fn high_signals() -> DeviceSignals {
    fragment_to_signals(high_fragment())
}

pub fn missing_signals() -> DeviceSignals {
    DeviceSignals::empty()
}

pub fn fragment_to_signals(fragment: SignalFragment) -> DeviceSignals {
    let mut signals = DeviceSignals::empty();
    if let Some(identity) = fragment.identity {
        signals.identity = identity;
    }
    if let Some(cpu) = fragment.cpu {
        signals.cpu = cpu;
    }
    if let Some(memory) = fragment.memory {
        signals.memory = memory;
    }
    signals.gpu = fragment.gpu;
    if let Some(display) = fragment.display {
        signals.display = display;
    }
    signals.claims = fragment.claims;
    signals
}

/// Builds a detector backed by a single fixture source.
pub fn detector_for(
    fragment: SignalFragment,
    cache_capacity: usize,
) -> Arc<DeviceCapabilityDetector> {
    let source = FakeSource::ok("fixture", fragment);
    DeviceCapabilityDetector::new(
        bevy_device_capability::DetectorConfig::default()
            .with_source(source)
            .with_cache_capacity(cache_capacity),
    )
}

/// Builds a detector backed by a named fixture source handle (for call counts).
pub fn detector_for_source(
    source: Arc<FakeSource>,
    cache_capacity: usize,
) -> Arc<DeviceCapabilityDetector> {
    DeviceCapabilityDetector::new(
        bevy_device_capability::DetectorConfig::default()
            .with_source(source)
            .with_cache_capacity(cache_capacity),
    )
}
