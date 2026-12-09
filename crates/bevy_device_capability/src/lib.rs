//! # `bevy_device_capability`
//!
//! A resilient device capability detection component for the Bevy startup flow.
//!
//! It fixes the failure mode where a single build trusts a spoofed marketing
//! model or a tampered capability report, classifies a low-end phone as
//! high-end and auto-selects high graphics (leading to ~10 fps). The detector
//! fuses independent evidence channels (GPU adapter, board/SoC, CPU core,
//! cores/frequency, memory, marketing model and untrusted claims), validates
//! every value, cross-checks channels for forgery, applies conservative vetoes,
//! bounds every source timeout and the probe cache, and is safe for concurrent
//! use.
//!
//! ## Quick start (startup flow)
//!
//! ```
//! use bevy_device_capability::detect_startup;
//!
//! let probe = detect_startup(None);
//! println!("tier={} quality={}", probe.profile.tier, probe.profile.quality.as_str());
//! // Map probe.profile.quality into the engine's render settings before the
//! // first frame. On missing evidence the tier is `Unknown` and the recommended
//! // quality is the conservative low preset.
//! ```
//!
//! For Bevy `App` integration enable the `bevy` feature and add
//! [`bevy::DeviceCapabilityPlugin`]. For renderer-supplied GPU info, build a
//! [`DeviceCapabilityDetector`] and call
//! [`DeviceCapabilityDetector::resolve_signals`] with the adapter report.
//!
//! ## Guarantees
//!
//! - Four conclusions (`low` / `mid` / `high` / `unknown`) from a deterministic
//!   pure evaluator.
//! - Forged identifiers and tampered reports are detected and neutralized;
//!   timeouts and panics are contained and reported as events/stats.
//! - The conclusion cache is an LRU with a hard capacity ceiling
//!   ([`cache::HARD_MAX_CACHE_CAPACITY`]).
//! - Concurrent calls are race-free (`Send + Sync` detector, mutex-protected
//!   cache, per-key `OnceLock` single-flight) and return identical conclusions.

#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

pub mod cache;
pub mod database;
pub mod detector;
pub mod evaluate;
pub mod observability;
pub mod platform;
pub mod signals;
pub mod tier;

#[cfg(feature = "bevy")]
pub mod bevy;

pub use cache::{BoundedLruCache, DEFAULT_CACHE_CAPACITY, HARD_MAX_CACHE_CAPACITY};
pub use detector::{
    DetectorConfig, DeviceCapabilityDetector, FakeSource, GpuReportSource, DEFAULT_KEY,
};
pub use evaluate::{evaluate, DeviceProfile, ProfileFlags, ProfileReason};
pub use observability::{
    EventLog, ProbeEvent, ProbeEventSink, ProbeStats, StatsSnapshot, DEFAULT_EVENT_RING_CAPACITY,
};
pub use signals::{
    CapabilityClaim, CpuInfo, DeviceIdentity, DeviceSignals, DisplayInfo, GpuInfo, MemoryInfo,
    OsKind, ProbeSource, SignalFragment, SourceError,
};
pub use tier::{DeviceTier, QualityLevel, QualityProfile};

/// Result of the convenience one-shot startup probe.
pub struct StartupProbe {
    /// The shared, cached conclusion.
    pub profile: alloc::sync::Arc<DeviceProfile>,
    /// The detector (keep it to read events/stats or refine with GPU data).
    pub detector: alloc::sync::Arc<DeviceCapabilityDetector>,
}

impl StartupProbe {
    /// The recommended quality profile for the detected device.
    pub fn quality(&self) -> QualityProfile {
        QualityProfile::for_tier(self.profile.tier)
    }

    /// Recent observability events (timeouts, rejections, forgery flags...).
    pub fn events(&self) -> Vec<ProbeEvent> {
        self.detector.recent_events()
    }

    /// Counters snapshot.
    pub fn stats(&self) -> StatsSnapshot {
        self.detector.stats()
    }
}

/// Runs the default bounded platform probe once for the startup flow.
///
/// `gpu` is the optional graphics-adapter observation collected after the
/// renderer is available; pass `None` when probing before renderer
/// initialization (CPU/SoC/memory/identity still classify reliably).
///
/// This never panics on hostile input or unavailable sources: every failure
/// mode degrades to [`DeviceTier::Unknown`] or a conservative lower tier and
/// is recorded in the returned detector's event ring and stats.
pub fn detect_startup(gpu: Option<GpuInfo>) -> StartupProbe {
    let mut config = DetectorConfig::default();

    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use platform::{CpuSource, IdentitySource, MemorySource};
        config = config
            .with_source(alloc::sync::Arc::new(IdentitySource::new()))
            .with_source(alloc::sync::Arc::new(CpuSource::new()))
            .with_source(alloc::sync::Arc::new(MemorySource::new()));
    }

    if let Some(gpu) = gpu {
        config = config.with_source(GpuReportSource::new(gpu));
    }

    let detector = DeviceCapabilityDetector::new(config);
    let profile = detector.detect();
    StartupProbe { profile, detector }
}
