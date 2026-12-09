//! Raw, untrusted device observations.
//!
//! Every field is optional because any individual source may be absent,
//! unsupported, time out or return garbage. Strings and numbers are treated as
//! hostile input: the evaluator validates ranges, normalizes text and never
//! panics on malformed reports.

use crate::tier::DeviceTier;

/// Maximum length (in bytes) accepted for any single text field. Larger values
/// are truncated, which keeps a tampered report from exhausting memory.
pub const MAX_TEXT_LEN: usize = 128;

/// Maximum number of capability claims accepted from one probe pass.
pub const MAX_CLAIMS: usize = 16;

/// Operating system family reported by a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsKind {
    /// Android (typically a phone or tablet).
    Android,
    /// Desktop/server Linux or another Unix-like OS.
    Linux,
    /// Microsoft Windows.
    Windows,
    /// Apple macOS.
    MacOs,
    /// Apple iOS.
    Ios,
    /// WebAssembly / browser target.
    Wasm,
    /// Anything else.
    Other,
}

impl OsKind {
    /// Parses a loose OS name coming from a property or `std::env::consts`.
    pub fn parse(value: &str) -> Self {
        let v = value.to_ascii_lowercase();
        if v.contains("android") {
            Self::Android
        } else if v.contains("linux") || v.contains("unix") {
            Self::Linux
        } else if v.contains("windows") || v.contains("win32") {
            Self::Windows
        } else if v.contains("mac") || v.contains("darwin") || v.contains("osx") {
            Self::MacOs
        } else if v.contains("ios") {
            Self::Ios
        } else if v.contains("wasm") || v.contains("web") {
            Self::Wasm
        } else {
            Self::Other
        }
    }
}

/// Device identity fields, typically from system properties or the platform.
///
/// The marketing `model`/`manufacturer` strings are the easiest fields to
/// forge (spoofed properties, device-farm profiles, fake build fingerprints),
/// so they are only one input to cross-validation. `board`/`hardware`/`soc`
/// and the GPU name carry more weight.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceIdentity {
    /// Marketing model, e.g. `"SM-S918B"` or `"Redmi 9A"`.
    pub model: Option<String>,
    /// Manufacturer, e.g. `"samsung"`, `"Xiaomi"`.
    pub manufacturer: Option<String>,
    /// Product brand, e.g. `"samsung"`, `"Redmi"`.
    pub brand: Option<String>,
    /// Board/platform identifier, e.g. `"sm8550"`, `"mt6739"`, `"msm8917"`.
    pub board: Option<String>,
    /// Hardware family, e.g. `"qcom"`, `"mt6739"`.
    pub hardware: Option<String>,
    /// Explicit SoC/marketing chip name when known, e.g. `"Snapdragon 8 Gen 2"`.
    pub soc: Option<String>,
    /// CPU ABI, e.g. `"arm64-v8a"`, `"x86_64"`.
    pub abi: Option<String>,
    /// Operating system family.
    pub os: Option<OsKind>,
    /// OS version string.
    pub os_version: Option<String>,
}

impl DeviceIdentity {
    /// Stable fingerprint used as the cache key for this physical device.
    ///
    /// It combines the harder-to-spoof platform fields with the marketing
    /// model so that distinct forged profiles get distinct (bounded) cache
    /// entries while repeated probes of the same device hit the same entry.
    pub fn fingerprint(&self) -> String {
        let parts: Vec<String> = [
            self.board.as_deref(),
            self.hardware.as_deref(),
            self.soc.as_deref(),
            self.model.as_deref(),
            self.abi.as_deref(),
        ]
        .into_iter()
        .filter_map(|value| value.map(normalize_text))
        .filter(|value| !value.is_empty())
        .collect();
        parts.join("|")
    }
}

/// CPU observations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuInfo {
    /// Logical cores visible to the process.
    pub logical_cores: Option<u32>,
    /// Maximum rated frequency in MHz (from `cpufreq` or equivalent).
    pub max_freq_mhz: Option<u32>,
    /// CPU core part description, e.g. `"Cortex-A53"` or `"Cortex-X3"`.
    pub part: Option<String>,
}

/// Memory observations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryInfo {
    /// Total physical memory in bytes.
    pub total_bytes: Option<u64>,
    /// Currently available memory in bytes.
    pub available_bytes: Option<u64>,
}

/// GPU / graphics adapter observations.
///
/// In the real startup flow this is populated from the graphics backend adapter
/// info (for example `wgpu::AdapterInfo` and its limits); the detector never
/// depends on a specific graphics crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuInfo {
    /// Adapter name, e.g. `"Adreno (TM) 740"`, `"Mali-G52 MC2"`.
    pub name: String,
    /// Vendor name when available, e.g. `"Qualcomm"`, `"ARM"`, `"ImgTec"`.
    pub vendor: Option<String>,
    /// PCI/vendor id when the backend exposes one.
    pub vendor_id: Option<u32>,
    /// Device id when the backend exposes one.
    pub device_id: Option<u32>,
    /// Graphics backend, e.g. `"vulkan"`, `"metal"`, `"dx12"`, `"opengl"`.
    pub backend: Option<String>,
    /// Maximum 2D texture dimension supported by the adapter.
    pub max_texture_dimension: Option<u32>,
    /// Reported compute units / shader cores when available.
    pub compute_units: Option<u32>,
}

impl GpuInfo {
    /// Creates a GPU observation from its name.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            vendor: None,
            vendor_id: None,
            device_id: None,
            backend: None,
            max_texture_dimension: None,
            compute_units: None,
        }
    }
}

/// Display / screen observations relevant to render resolution cost.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisplayInfo {
    /// Horizontal resolution in physical pixels.
    pub width_px: Option<u32>,
    /// Vertical resolution in physical pixels.
    pub height_px: Option<u32>,
    /// Panel refresh rate in hertz.
    pub refresh_rate_hz: Option<u32>,
    /// Screen density in dots per inch.
    pub density_dpi: Option<u32>,
}

/// A self-reported capability claim from a vendor property, SDK or config file.
///
/// Claims are **untrusted hints**. A tampered report may claim a flagship tier
/// or impossible numeric values; the evaluator validates and cross-checks them
/// against physical observations and never lets a claim raise the tier on its
/// own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityClaim {
    /// Identifies the reporting channel, e.g. `"ro.game.perf.level"`.
    pub source: String,
    /// Claimed tier (may be arbitrary text parsed into [`DeviceTier`]).
    pub claimed_tier: Option<DeviceTier>,
    /// Claimed abstract performance score (`0..=1000` expected).
    pub performance_score: Option<u32>,
    /// Claimed CPU core count.
    pub cpu_cores: Option<u32>,
    /// Claimed total memory in bytes.
    pub memory_bytes: Option<u64>,
    /// Claimed GPU model name.
    pub gpu_name: Option<String>,
    /// Claimed maximum texture dimension.
    pub max_texture_dimension: Option<u32>,
}

impl CapabilityClaim {
    /// Creates an empty claim attributed to `source`.
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            claimed_tier: None,
            performance_score: None,
            cpu_cores: None,
            memory_bytes: None,
            gpu_name: None,
            max_texture_dimension: None,
        }
    }
}

/// The merged set of observations used as evaluator input.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceSignals {
    /// Device identity fields (model, board, ABI, OS).
    pub identity: DeviceIdentity,
    /// CPU observations.
    pub cpu: CpuInfo,
    /// Memory observations.
    pub memory: MemoryInfo,
    /// Graphics adapter observation, when the backend reported one.
    pub gpu: Option<GpuInfo>,
    /// Display observations.
    pub display: DisplayInfo,
    /// Raw capability claims; at most [`MAX_CLAIMS`] are retained.
    pub claims: Vec<CapabilityClaim>,
}

impl DeviceSignals {
    /// Creates an empty signal set (the "information missing" baseline).
    pub fn empty() -> Self {
        Self::default()
    }

    /// Appends a claim, enforcing the hard count cap.
    pub fn push_claim(&mut self, claim: CapabilityClaim) {
        if self.claims.len() < MAX_CLAIMS {
            self.claims.push(claim);
        }
    }

    /// Stable device fingerprint for cache keying.
    pub fn fingerprint(&self) -> String {
        let mut key = self.identity.fingerprint();
        if let Some(gpu) = &self.gpu {
            let gpu = normalize_text(&gpu.name);
            if !gpu.is_empty() {
                if !key.is_empty() {
                    key.push('|');
                }
                key.push_str(&gpu);
            }
        }
        if key.is_empty() {
            "unknown-device".to_owned()
        } else {
            key
        }
    }
}

/// A partial observation contributed by one [`ProbeSource`].
///
/// Sources may fill any subset of fields; the detector merges fragments with
/// first-non-empty-wins semantics for scalar fields and appends claims.
#[derive(Debug, Clone, Default)]
pub struct SignalFragment {
    /// Identity fields contributed by the source.
    pub identity: Option<DeviceIdentity>,
    /// CPU fields contributed by the source.
    pub cpu: Option<CpuInfo>,
    /// Memory fields contributed by the source.
    pub memory: Option<MemoryInfo>,
    /// GPU fields contributed by the source.
    pub gpu: Option<GpuInfo>,
    /// Display fields contributed by the source.
    pub display: Option<DisplayInfo>,
    /// Capability claims contributed by the source.
    pub claims: Vec<CapabilityClaim>,
}

/// Error returned by a probe source. Timeouts are handled by the detector's
/// bounded executor rather than by the source itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// The source is not available on this platform/build.
    Unavailable(String),
    /// The source responded but its data was malformed.
    Invalid(String),
    /// The source worker panicked (caught by the detector).
    Panicked(String),
}

impl core::fmt::Display for SourceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Unavailable(msg) | Self::Invalid(msg) | Self::Panicked(msg) => f.write_str(msg),
        }
    }
}

impl core::error::Error for SourceError {}

/// A pluggable observation source.
///
/// Implementations must be `Send + Sync` because the detector may run sources
/// on worker threads and share the detector across threads. Implementations
/// should be quick; the detector enforces a per-source deadline regardless.
pub trait ProbeSource: Send + Sync {
    /// Stable source name used in events and diagnostics.
    fn name(&self) -> &str;
    /// Collects one fragment. May block; the caller applies a timeout and
    /// catches panics.
    fn collect(&self) -> Result<SignalFragment, SourceError>;
}

/// Normalizes arbitrary untrusted text for matching and keying:
///
/// - ASCII lowercases,
/// - maps separators (`_`, `-`, `/`, `.`, whitespace, parentheses) to spaces,
/// - collapses consecutive spaces,
/// - strips control characters and truncates to [`MAX_TEXT_LEN`] bytes on a
///   char boundary.
pub fn normalize_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_TEXT_LEN));
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch.is_control() || matches!(ch, '™' | '®' | '©') {
            continue;
        }
        let mapped = match ch {
            '_' | '-' | '/' | '.' | '\\' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ':' | ';'
            | '\t' | '\n' | '\r' => ' ',
            c => c.to_ascii_lowercase(),
        };
        if mapped == ' ' {
            if !prev_space && !out.is_empty() {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(mapped);
            prev_space = false;
        }
        if out.len() >= MAX_TEXT_LEN {
            break;
        }
    }
    out.trim().to_owned()
}

/// Truncates a string to at most `max` bytes on a char boundary.
pub fn truncate_text(raw: &str, max: usize) -> String {
    if raw.len() <= max {
        return raw.to_owned();
    }
    let mut end = max;
    while !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_handles_forged_messy_strings() {
        assert_eq!(normalize_text("  Adreno_(TM)-740/ "), "adreno tm 740");
        assert_eq!(normalize_text("SM-S918B"), "sm s918b");
        assert_eq!(normalize_text("Mali-G52 MC2"), "mali g52 mc2");
        assert_eq!(normalize_text("\u{0000}evil\n"), "evil");
    }

    #[test]
    fn fingerprint_is_stable_and_distinct() {
        let mut a = DeviceSignals::empty();
        a.identity.model = Some("SM-S918B".into());
        a.identity.board = Some("sm8550".into());
        let mut b = a.clone();
        b.identity.model = Some("SM-S928B".into());
        assert_eq!(a.fingerprint(), a.clone().fingerprint());
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_eq!(DeviceSignals::empty().fingerprint(), "unknown-device");
    }

    #[test]
    fn claims_are_capped() {
        let mut signals = DeviceSignals::empty();
        for i in 0..100 {
            signals.push_claim(CapabilityClaim::new(format!("src{i}")));
        }
        assert_eq!(signals.claims.len(), MAX_CLAIMS);
    }
}
