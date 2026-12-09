//! Bevy startup-flow integration (enabled with the `bevy` feature).
//!
//! ```toml
//! [dependencies]
//! bevy_device_capability = { path = "crates/bevy_device_capability", features = ["bevy"] }
//! ```
//!
//! ```ignore
//! use bevy::prelude::*;
//! use bevy_device_capability::bevy::DeviceCapabilityPlugin;
//!
//! fn main() {
//!     App::new()
//!         .add_plugins(DefaultPlugins)
//!         // Probes CPU/memory/identity with bounded timeouts and inserts the
//!         // detected tier + recommended quality as resources before the
//!         // first frame.
//!         .add_plugins(DeviceCapabilityPlugin::default())
//!         .run();
//! }
//! ```
//!
//! When the renderer already has a GPU adapter, feed its descriptor in via
//! [`DeviceCapabilityPlugin::with_gpu`] or, for fully custom wiring, construct
//! a [`crate::DeviceCapabilityDetector`] and call
//! [`crate::DeviceCapabilityDetector::resolve_signals`] with the adapter info.

use alloc::sync::Arc;

use bevy_app::{App, Plugin};
use bevy_ecs::prelude::Resource;
use bevy_log::{info, warn};

use crate::detector::{DetectorConfig, DeviceCapabilityDetector, GpuReportSource};
use crate::signals::GpuInfo;
use crate::tier::{DeviceTier, QualityProfile};

/// Resource holding the immutable detection conclusion for this run.
#[derive(Debug, Clone, Resource)]
pub struct DeviceCapability {
    /// The detected tier and full rationale.
    pub profile: Arc<crate::evaluate::DeviceProfile>,
}

/// Resource holding the auto-selected rendering quality knobs.
#[derive(Debug, Clone, Copy, Resource)]
pub struct DeviceQuality {
    /// Recommended quality profile for the detected tier.
    pub profile: QualityProfile,
}

/// Resource exposing the detector handle for late refinement (e.g. feeding the
/// wgpu adapter after renderer initialization) and diagnostics.
#[derive(Debug, Clone, Resource)]
pub struct DeviceCapabilityDetectorHandle {
    /// Shared detector.
    pub detector: Arc<DeviceCapabilityDetector>,
}

/// Bevy plugin that runs device capability detection during plugin build,
/// i.e. during `App` construction before the startup schedule runs.
#[derive(Default)]
pub struct DeviceCapabilityPlugin {
    detector: Option<Arc<DeviceCapabilityDetector>>,
    gpu: Option<GpuInfo>,
}

impl DeviceCapabilityPlugin {
    /// Creates the plugin with the default platform collectors and timeouts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Uses an already-constructed detector (fixtures, custom sources, shared
    /// handle with the rest of the startup flow).
    pub fn with_detector(mut self, detector: Arc<DeviceCapabilityDetector>) -> Self {
        self.detector = Some(detector);
        self
    }

    /// Supplies a GPU observation (e.g. from the graphics adapter) for the
    /// default detector built by the plugin. Ignored when a detector was
    /// provided via [`Self::with_detector`].
    pub fn with_gpu(mut self, gpu: GpuInfo) -> Self {
        self.gpu = Some(gpu);
        self
    }

    /// Builds the default detector from `config`.
    pub fn with_config(mut self, config: DetectorConfig) -> Self {
        self.detector = Some(DeviceCapabilityDetector::new(config));
        self
    }
}

impl Plugin for DeviceCapabilityPlugin {
    fn build(&self, app: &mut App) {
        let detector = match &self.detector {
            Some(detector) => detector.clone(),
            None => {
                let mut config = DetectorConfig::default();

                #[cfg(any(target_os = "linux", target_os = "android"))]
                {
                    use crate::platform::{CpuSource, IdentitySource, MemorySource};
                    config = config
                        .with_source(Arc::new(IdentitySource::new()))
                        .with_source(Arc::new(CpuSource::new()))
                        .with_source(Arc::new(MemorySource::new()));
                }

                if let Some(gpu) = self.gpu.clone() {
                    config = config.with_source(GpuReportSource::new(gpu));
                }

                DeviceCapabilityDetector::new(config)
            }
        };

        let profile = detector.detect();
        let quality = QualityProfile::for_tier(profile.tier);
        let stats = detector.stats();

        if profile.flags.bits() != 0 || stats.source_timeouts > 0 || stats.source_failures > 0 {
            warn!(
                "device capability probe degraded: tier={} score={} confidence={} flags=0x{:08x} \
                 timeouts={} failures={} rejected={} forgery={} tampered={}",
                profile.tier,
                profile.score,
                profile.confidence,
                profile.flags.bits(),
                stats.source_timeouts,
                stats.source_failures,
                stats.rejected_signals,
                stats.forgery_detections,
                stats.tampered_reports,
            );
        }

        info!(
            "device capability detected: tier={} quality={} score={} confidence={}",
            profile.tier,
            quality.level.as_str(),
            profile.score,
            profile.confidence,
        );

        app.insert_resource(DeviceCapability {
            profile: profile.clone(),
        });
        app.insert_resource(DeviceQuality { profile: quality });
        app.insert_resource(DeviceCapabilityDetectorHandle { detector });
    }
}

/// Returns the recommended quality level for a tier without touching Bevy.
pub fn quality_for_tier(tier: DeviceTier) -> QualityProfile {
    QualityProfile::for_tier(tier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detector::FakeSource;
    use crate::signals::{CpuInfo, DeviceIdentity, MemoryInfo, SignalFragment};

    fn low_fixture_fragment() -> SignalFragment {
        SignalFragment {
            identity: Some(DeviceIdentity {
                model: Some("Redmi 7A".into()),
                board: Some("msm8917".into()),
                ..DeviceIdentity::default()
            }),
            cpu: Some(CpuInfo {
                logical_cores: Some(4),
                max_freq_mhz: Some(1400),
                part: Some("Cortex-A53".into()),
            }),
            memory: Some(MemoryInfo {
                total_bytes: Some(2 * 1024 * 1024 * 1024),
                available_bytes: None,
            }),
            gpu: Some(GpuInfo::new("Adreno (TM) 308")),
            ..SignalFragment::default()
        }
    }

    #[test]
    fn plugin_inserts_low_tier_and_quality_resources() {
        let source = FakeSource::ok("fixture-low", low_fixture_fragment());
        let detector = DeviceCapabilityDetector::new(
            DetectorConfig::default()
                .with_source(source)
                .with_cache_capacity(4),
        );
        let mut app = App::new();
        app.add_plugins(DeviceCapabilityPlugin::new().with_detector(detector));

        let capability = app.world().resource::<DeviceCapability>();
        assert_eq!(capability.profile.tier, DeviceTier::Low);
        let quality = app.world().resource::<DeviceQuality>();
        assert_eq!(quality.profile.level, crate::tier::QualityLevel::Low);
        let handle = app.world().resource::<DeviceCapabilityDetectorHandle>();
        assert_eq!(handle.detector.cache_len(), 1);
    }

    #[test]
    fn default_plugin_builds_on_host_without_panic() {
        let mut app = App::new();
        app.add_plugins(DeviceCapabilityPlugin::default());
        let capability = app.world().resource::<DeviceCapability>();
        assert!(matches!(
            capability.profile.tier,
            DeviceTier::Low | DeviceTier::Mid | DeviceTier::High | DeviceTier::Unknown
        ));
    }
}
