//! Device capability tiers and the graphics quality presets derived from them.

/// The four conclusion classes produced by the detector.
///
/// [`DeviceTier::Unknown`] is a first-class result: it means the available
/// evidence was insufficient (sources missing or timing out). The startup flow
/// must map it to a *conservative* quality preset, never to high quality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceTier {
    /// Entry-level hardware (old SoC/GPU, small RAM) where high effects cause
    /// unplayable frame rates.
    Low,
    /// Mainstream hardware that can run the default feature set at moderate
    /// resolution/effects.
    Mid,
    /// Flagship or desktop-class hardware with ample headroom.
    High,
    /// No trustworthy evidence was collected. Treated conservatively.
    Unknown,
}

impl DeviceTier {
    /// Stable machine-readable name used in logs, events and cache keys.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Mid => "mid",
            Self::High => "high",
            Self::Unknown => "unknown",
        }
    }

    /// Ordered capability rank; [`None`] for [`Self::Unknown`].
    pub const fn rank(self) -> Option<u8> {
        match self {
            Self::Low => Some(0),
            Self::Mid => Some(1),
            Self::High => Some(2),
            Self::Unknown => None,
        }
    }

    /// Parses a tier name produced by [`DeviceTier::as_str`] or by an external
    /// capability report. Invalid input yields [`Self::Unknown`] rather than a
    /// guessed tier.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "low" | "l" | "0" => Self::Low,
            "mid" | "medium" | "middle" | "m" | "1" => Self::Mid,
            "high" | "h" | "2" => Self::High,
            _ => Self::Unknown,
        }
    }

    /// The quality level the startup flow should auto-select for this tier.
    ///
    /// Missing information conservatively resolves to the low preset so that a
    /// device which could not be probed never gets high graphics by default.
    pub const fn recommended_quality(self) -> QualityLevel {
        match self {
            Self::Low | Self::Unknown => QualityLevel::Low,
            Self::Mid => QualityLevel::Medium,
            Self::High => QualityLevel::High,
        }
    }
}

impl core::fmt::Display for DeviceTier {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Three concrete rendering quality levels handed to the startup flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QualityLevel {
    /// Conservative preset targeting stable frame rates on weak/unknown devices.
    Low,
    /// Balanced preset for mainstream devices.
    Medium,
    /// Full preset for high-end devices.
    High,
}

impl QualityLevel {
    /// Stable machine-readable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// Concrete, engine-agnostic rendering knobs for the auto-selected preset.
///
/// The startup flow maps these onto engine types (for example `Msaa`,
/// `ShadowMapMode` and the render scale). The values are deliberately
/// conservative for [`DeviceTier::Low`] and [`DeviceTier::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualityProfile {
    /// The tier the profile was derived from.
    pub tier: DeviceTier,
    /// The selected quality level.
    pub level: QualityLevel,
    /// Render-target scale relative to the window resolution (`0.0..=1.0`).
    pub texture_resolution_scale: f32,
    /// MSAA sample count (`1` disables multisampling).
    pub msaa_samples: u32,
    /// Whether dynamic shadows are enabled.
    pub shadows_enabled: bool,
    /// Shadow atlas/map edge length in pixels.
    pub shadow_map_size: u32,
    /// Whether bloom post-processing is enabled.
    pub bloom_enabled: bool,
    /// Whether screen-space reflections are enabled.
    pub screen_space_reflections: bool,
    /// Whether volumetric fog is enabled.
    pub volumetric_fog: bool,
    /// Maximum anisotropic filtering level.
    pub anisotropy: u32,
    /// Optional frame-rate cap suggested for thermal safety (`None` = uncapped).
    pub max_fps: Option<u32>,
}

impl QualityProfile {
    /// Builds the recommended preset for a detected tier.
    pub fn for_tier(tier: DeviceTier) -> Self {
        match tier {
            DeviceTier::High => Self {
                tier,
                level: QualityLevel::High,
                texture_resolution_scale: 1.0,
                msaa_samples: 4,
                shadows_enabled: true,
                shadow_map_size: 2048,
                bloom_enabled: true,
                screen_space_reflections: true,
                volumetric_fog: true,
                anisotropy: 16,
                max_fps: None,
            },
            DeviceTier::Mid => Self {
                tier,
                level: QualityLevel::Medium,
                texture_resolution_scale: 0.85,
                msaa_samples: 2,
                shadows_enabled: true,
                shadow_map_size: 1024,
                bloom_enabled: true,
                screen_space_reflections: false,
                volumetric_fog: false,
                anisotropy: 8,
                max_fps: Some(60),
            },
            DeviceTier::Low => Self {
                tier,
                level: QualityLevel::Low,
                texture_resolution_scale: 0.5,
                msaa_samples: 1,
                shadows_enabled: false,
                shadow_map_size: 512,
                bloom_enabled: false,
                screen_space_reflections: false,
                volumetric_fog: false,
                anisotropy: 2,
                max_fps: Some(30),
            },
            DeviceTier::Unknown => Self {
                // Missing evidence must never promote quality: use the low
                // preset but keep the tier visible so the UI can offer manual
                // override and telemetry can flag the fallback.
                tier,
                level: QualityLevel::Low,
                texture_resolution_scale: 0.6,
                msaa_samples: 1,
                shadows_enabled: false,
                shadow_map_size: 512,
                bloom_enabled: false,
                screen_space_reflections: false,
                volumetric_fog: false,
                anisotropy: 2,
                max_fps: Some(30),
            },
        }
    }

    /// The safe fallback used when probing itself fails before any tier exists.
    pub const fn safe_default() -> Self {
        Self {
            tier: DeviceTier::Unknown,
            level: QualityLevel::Low,
            texture_resolution_scale: 0.6,
            msaa_samples: 1,
            shadows_enabled: false,
            shadow_map_size: 512,
            bloom_enabled: false,
            screen_space_reflections: false,
            volumetric_fog: false,
            anisotropy: 2,
            max_fps: Some(30),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_never_maps_to_high_quality() {
        assert_eq!(DeviceTier::Unknown.recommended_quality(), QualityLevel::Low);
        assert_eq!(DeviceTier::Low.recommended_quality(), QualityLevel::Low);
        assert_eq!(DeviceTier::Mid.recommended_quality(), QualityLevel::Medium);
        assert_eq!(DeviceTier::High.recommended_quality(), QualityLevel::High);
    }

    #[test]
    fn parse_tier_is_lenient_but_safe() {
        assert_eq!(DeviceTier::parse("HIGH"), DeviceTier::High);
        assert_eq!(DeviceTier::parse(" medium "), DeviceTier::Mid);
        assert_eq!(DeviceTier::parse("whatever"), DeviceTier::Unknown);
        assert_eq!(DeviceTier::parse(""), DeviceTier::Unknown);
    }

    #[test]
    fn quality_profiles_are_monotonic_in_expensive_features() {
        let low = QualityProfile::for_tier(DeviceTier::Low);
        let mid = QualityProfile::for_tier(DeviceTier::Mid);
        let high = QualityProfile::for_tier(DeviceTier::High);
        assert!(low.texture_resolution_scale <= mid.texture_resolution_scale);
        assert!(mid.texture_resolution_scale <= high.texture_resolution_scale);
        assert!(low.shadow_map_size <= mid.shadow_map_size);
        assert!(mid.shadow_map_size <= high.shadow_map_size);
        assert!(!low.shadows_enabled);
        assert!(high.shadows_enabled);
    }
}
