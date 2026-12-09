//! Pure, deterministic classification of [`DeviceSignals`] into a
//! [`DeviceProfile`].
//!
//! The evaluator is total: malformed numbers, absurd values, missing fields and
//! contradictory reports never panic. Scoring is a fixed weighted blend over
//! independent evidence channels, followed by conservative vetoes from the
//! hardest-to-forge physical channels. Marketing model strings and
//! self-reported claims can never raise the tier on their own.

use crate::database::{
    match_table, TableEntry, BOARD_TABLE, CPU_CORE_TABLE, GPU_TABLE, MODEL_TABLE,
};
use crate::signals::{normalize_text, CapabilityClaim, DeviceSignals, MAX_TEXT_LEN};
use crate::tier::{DeviceTier, QualityLevel};

/// Score at or below which a device is classified [`DeviceTier::Low`].
pub const LOW_SCORE_MAX: u16 = 299;
/// Score at or below which a device is classified [`DeviceTier::Mid`].
pub const MID_SCORE_MAX: u16 = 649;

/// Weight of each evidence channel. The weights sum to 100 across the
/// physical/spec channels; claims and marketing models are deliberately small
/// or zero and only participate in conflict detection.
const WEIGHT_GPU: u16 = 38;
const WEIGHT_BOARD: u16 = 24;
const WEIGHT_MODEL: u16 = 8;
const WEIGHT_CPU_CORE: u16 = 10;
const WEIGHT_CPU_FACTS: u16 = 8;
const WEIGHT_MEMORY: u16 = 12;

const MIN_MEMORY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_MEMORY_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

/// Named evidence channel, used in reasons and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    /// GPU adapter name evidence.
    Gpu,
    /// Board/SoC/platform identifier evidence.
    Board,
    /// Marketing model evidence (low trust alone).
    Model,
    /// CPU core microarchitecture evidence.
    CpuCore,
    /// Numeric CPU facts (cores and frequency).
    CpuFacts,
    /// Total-memory evidence.
    Memory,
    /// A self-reported capability claim (never scored directly).
    Claim,
}

impl ChannelKind {
    /// Stable name for events.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gpu => "gpu",
            Self::Board => "board",
            Self::Model => "model",
            Self::CpuCore => "cpu_core",
            Self::CpuFacts => "cpu_facts",
            Self::Memory => "memory",
            Self::Claim => "claim",
        }
    }
}

/// Structured, machine-checkable decision reasons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileReason {
    /// A knowledge-base entry contributed evidence.
    ChannelUsed {
        /// The channel that produced the evidence.
        channel: ChannelKind,
        /// The matched (normalized) identifier text.
        pattern: String,
        /// Tier implied by the matched entry.
        tier: DeviceTier,
        /// Baseline score of the matched entry.
        score: u16,
    },
    /// An out-of-range or malformed field was ignored.
    ValueRejected {
        /// Name of the rejected field.
        field: &'static str,
        /// Human-readable rejection detail.
        detail: String,
    },
    /// Marketing identity contradicts physical platform/GPU evidence.
    ForgerySuspected {
        /// Description of the contradiction.
        detail: String,
    },
    /// A capability claim contradicts independent evidence.
    ReportTampered {
        /// Reporting channel/claims source.
        source: String,
        /// Description of the conflict.
        detail: String,
    },
    /// One or more collection sources timed out or failed.
    DegradedSources {
        /// Number of timed-out sources.
        timeouts: u32,
        /// Number of failed/panicked sources.
        failures: u32,
    },
    /// A conservative physical-channel veto capped the final tier.
    ConservativeVeto {
        /// The channel that imposed the cap.
        channel: ChannelKind,
        /// The vetoed tier ceiling.
        tier: DeviceTier,
    },
    /// No trustworthy evidence was available; the result is unknown.
    InsufficientEvidence,
}

/// Bit flags describing special conditions of a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProfileFlags(u32);

impl ProfileFlags {
    /// No flags set.
    pub const NONE: Self = Self(0);
    /// Forged/inconsistent device identifier detected.
    pub const FORGERY_SUSPECTED: Self = Self(1 << 0);
    /// Tampered capability report detected and ignored.
    pub const TAMPERED_REPORT: Self = Self(1 << 1);
    /// One or more sources timed out or failed.
    pub const DEGRADED_SOURCES: Self = Self(1 << 2);
    /// A conservative veto lowered the fused tier.
    pub const CONSERVATIVE_VETO: Self = Self(1 << 3);
    /// Some expected channels were missing.
    pub const PARTIAL_EVIDENCE: Self = Self(1 << 4);

    /// Returns the raw bit representation.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns `true` if every bit in `other` is set in `self`.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Inserts all bits of `other` into `self`.
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// The immutable conclusion of one probe evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceProfile {
    /// Cache/identity key (normalized device fingerprint).
    pub key: String,
    /// Final four-way tier.
    pub tier: DeviceTier,
    /// Recommended quality level for the startup flow.
    pub quality: QualityLevel,
    /// Fused capability score in `0..=1000` (consistent with `tier`).
    pub score: u16,
    /// Confidence in `0..=100`, reduced by missing/conflicting evidence.
    pub confidence: u8,
    /// Condition flags.
    pub flags: ProfileFlags,
    /// Human/machine-readable rationale (bounded).
    pub reasons: Vec<ProfileReason>,
}

impl DeviceProfile {
    /// Returns `true` when the decision is the safe unknown fallback.
    pub fn is_unknown(&self) -> bool {
        self.tier == DeviceTier::Unknown
    }
}

/// Maps a fused score band to a tier.
pub const fn tier_from_score(score: u16) -> DeviceTier {
    if score <= LOW_SCORE_MAX {
        DeviceTier::Low
    } else if score <= MID_SCORE_MAX {
        DeviceTier::Mid
    } else {
        DeviceTier::High
    }
}

/// Returns the lower of two known tiers; [`DeviceTier::Unknown`] is ignored.
fn min_known_tier(a: DeviceTier, b: DeviceTier) -> DeviceTier {
    match (a.rank(), b.rank()) {
        (Some(ra), Some(rb)) => {
            if ra <= rb {
                a
            } else {
                b
            }
        }
        (Some(_), None) => a,
        (None, Some(_)) => b,
        (None, None) => DeviceTier::Unknown,
    }
}

fn bounded_text(raw: &str) -> String {
    let normalized = normalize_text(raw);
    if normalized.len() > MAX_TEXT_LEN {
        normalized[..MAX_TEXT_LEN].to_owned()
    } else {
        normalized
    }
}

fn reject(reasons: &mut Vec<ProfileReason>, field: &'static str, detail: impl Into<String>) {
    if reasons.len() < 32 {
        reasons.push(ProfileReason::ValueRejected {
            field,
            detail: detail.into(),
        });
    }
}

fn add_reason(reasons: &mut Vec<ProfileReason>, reason: ProfileReason) {
    if reasons.len() < 32 {
        reasons.push(reason);
    }
}

/// One weighted evidence contribution.
struct Evidence {
    channel: ChannelKind,
    weight: u16,
    score: u16,
    tier: DeviceTier,
}

fn entry_evidence(entry: &TableEntry, channel: ChannelKind, weight: u16) -> Evidence {
    Evidence {
        channel,
        weight,
        score: entry.score,
        tier: entry.tier,
    }
}

fn cores_score(cores: u32) -> u16 {
    match cores {
        0..=4 => 200,
        5..=6 => 300,
        7..=8 => 560,
        9..=12 => 700,
        _ => 760,
    }
}

fn freq_score(mhz: u32) -> u16 {
    match mhz {
        0..=1399 => 150,
        1400..=1799 => 260,
        1800..=2199 => 380,
        2200..=2599 => 520,
        2600..=2999 => 660,
        _ => 800,
    }
}

fn memory_score(bytes: u64) -> u16 {
    let gb = bytes / (1024 * 1024 * 1024);
    match gb {
        0..=1 => 90,
        2 => 180,
        3 => 260,
        4 => 380,
        5..=6 => 500,
        7..=8 => 660,
        9..=15 => 760,
        _ => 840,
    }
}

/// Pure classification entry point. Never panics on any input.
pub fn evaluate(signals: &DeviceSignals) -> DeviceProfile {
    let key = signals.fingerprint();
    let mut reasons: Vec<ProfileReason> = Vec::new();
    let mut flags = ProfileFlags::NONE;
    let mut evidence: Vec<Evidence> = Vec::new();
    let mut text_tiers: Vec<(ChannelKind, DeviceTier, String)> = Vec::new();

    // --- GPU channel (highest-trust graphics evidence) ---------------------
    if let Some(gpu) = &signals.gpu {
        if gpu.name.trim().is_empty() {
            reject(&mut reasons, "gpu.name", "empty GPU name");
        } else if let Some(entry) = match_table(&gpu.name, GPU_TABLE) {
            evidence.push(entry_evidence(entry, ChannelKind::Gpu, WEIGHT_GPU));
            text_tiers.push((ChannelKind::Gpu, entry.tier, entry.pattern.to_owned()));
            add_reason(
                &mut reasons,
                ProfileReason::ChannelUsed {
                    channel: ChannelKind::Gpu,
                    pattern: bounded_text(&gpu.name),
                    tier: entry.tier,
                    score: entry.score,
                },
            );
        } else {
            add_reason(
                &mut reasons,
                ProfileReason::ChannelUsed {
                    channel: ChannelKind::Gpu,
                    pattern: bounded_text(&gpu.name),
                    tier: DeviceTier::Unknown,
                    score: 0,
                },
            );
        }
        if let Some(dim) = gpu.max_texture_dimension
            && !(64..=131_072).contains(&dim)
        {
            reject(
                &mut reasons,
                "gpu.max_texture_dimension",
                format!("implausible value {dim}"),
            );
        }
        if let Some(units) = gpu.compute_units
            && !(1..=256).contains(&units)
        {
            reject(
                &mut reasons,
                "gpu.compute_units",
                format!("implausible value {units}"),
            );
        }
    }

    // --- Board / SoC channel (platform identifier, hard to spoof quietly) -
    let identity = &signals.identity;
    let board_match = [
        identity.board.as_deref(),
        identity.soc.as_deref(),
        identity.hardware.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find_map(|raw| match_table(raw, BOARD_TABLE).map(|entry| (raw, entry)));
    if let Some((raw, entry)) = board_match {
        evidence.push(entry_evidence(entry, ChannelKind::Board, WEIGHT_BOARD));
        text_tiers.push((ChannelKind::Board, entry.tier, entry.pattern.to_owned()));
        add_reason(
            &mut reasons,
            ProfileReason::ChannelUsed {
                channel: ChannelKind::Board,
                pattern: bounded_text(raw),
                tier: entry.tier,
                score: entry.score,
            },
        );
    }

    // --- Marketing model channel (low trust, cross-checked) ---------------
    if let Some(model) = identity.model.as_deref() {
        if model.trim().is_empty() {
            reject(&mut reasons, "identity.model", "empty model");
        } else if let Some(entry) = match_table(model, MODEL_TABLE) {
            evidence.push(entry_evidence(entry, ChannelKind::Model, WEIGHT_MODEL));
            text_tiers.push((ChannelKind::Model, entry.tier, entry.pattern.to_owned()));
            add_reason(
                &mut reasons,
                ProfileReason::ChannelUsed {
                    channel: ChannelKind::Model,
                    pattern: bounded_text(model),
                    tier: entry.tier,
                    score: entry.score,
                },
            );
        }
    }

    // --- CPU core microarchitecture ---------------------------------------
    if let Some(part) = signals.cpu.part.as_deref()
        && let Some(entry) = match_table(part, CPU_CORE_TABLE)
    {
        evidence.push(entry_evidence(entry, ChannelKind::CpuCore, WEIGHT_CPU_CORE));
        text_tiers.push((ChannelKind::CpuCore, entry.tier, entry.pattern.to_owned()));
        add_reason(
            &mut reasons,
            ProfileReason::ChannelUsed {
                channel: ChannelKind::CpuCore,
                pattern: bounded_text(part),
                tier: entry.tier,
                score: entry.score,
            },
        );
    }

    // --- CPU numeric facts -------------------------------------------------
    let mut cpu_scores: Vec<u16> = Vec::new();
    if let Some(cores) = signals.cpu.logical_cores {
        if (1..=256).contains(&cores) {
            cpu_scores.push(cores_score(cores));
        } else {
            reject(
                &mut reasons,
                "cpu.logical_cores",
                format!("implausible core count {cores}"),
            );
        }
    }
    if let Some(freq) = signals.cpu.max_freq_mhz {
        if (100..=10_000).contains(&freq) {
            cpu_scores.push(freq_score(freq));
        } else {
            reject(
                &mut reasons,
                "cpu.max_freq_mhz",
                format!("implausible frequency {freq}"),
            );
        }
    }
    if let Some(score) = blend_optional(&cpu_scores, &[0.4, 0.6]) {
        evidence.push(Evidence {
            channel: ChannelKind::CpuFacts,
            weight: WEIGHT_CPU_FACTS,
            score,
            tier: tier_from_score(score),
        });
        add_reason(
            &mut reasons,
            ProfileReason::ChannelUsed {
                channel: ChannelKind::CpuFacts,
                pattern: String::from("cores/frequency"),
                tier: tier_from_score(score),
                score,
            },
        );
    }

    // --- Memory ------------------------------------------------------------
    if let Some(total) = signals.memory.total_bytes {
        if (MIN_MEMORY_BYTES..=MAX_MEMORY_BYTES).contains(&total) {
            let score = memory_score(total);
            evidence.push(Evidence {
                channel: ChannelKind::Memory,
                weight: WEIGHT_MEMORY,
                score,
                tier: tier_from_score(score),
            });
            add_reason(
                &mut reasons,
                ProfileReason::ChannelUsed {
                    channel: ChannelKind::Memory,
                    pattern: format!("{:.1} GiB", total as f64 / (1024.0 * 1024.0 * 1024.0)),
                    tier: tier_from_score(score),
                    score,
                },
            );
        } else {
            reject(
                &mut reasons,
                "memory.total_bytes",
                format!("implausible size {total}"),
            );
        }
    }

    // --- Untrusted capability claims: validate + cross-check only ----------
    for claim in &signals.claims {
        inspect_claim(claim, &text_tiers, &mut reasons, &mut flags);
    }

    // --- Cross-channel forgery / tamper detection -------------------------
    detect_identity_conflicts(&text_tiers, &mut reasons, &mut flags);

    // --- Fusion ------------------------------------------------------------
    let weight_total: u16 = evidence.iter().map(|e| e.weight).sum();

    if weight_total == 0 {
        add_reason(&mut reasons, ProfileReason::InsufficientEvidence);
        return DeviceProfile {
            key,
            tier: DeviceTier::Unknown,
            quality: QualityLevel::Low,
            score: 0,
            confidence: 0,
            flags,
            reasons,
        };
    }

    let weighted: u32 = evidence
        .iter()
        .map(|e| u32::from(e.score) * u32::from(e.weight))
        .sum();
    let mut score = (weighted / u32::from(weight_total)) as u16;

    if weight_total < 100 {
        flags.insert(ProfileFlags::PARTIAL_EVIDENCE);
    }

    // Conservative veto: marketing/model evidence is excluded; every physical
    // channel can cap the result at its own tier. This is what prevents a
    // forged high-end identifier from promoting a low-end device.
    let mut veto_tier = DeviceTier::High;
    for evidence_item in &evidence {
        if evidence_item.channel == ChannelKind::Model {
            continue;
        }
        let channel_tier = evidence_item.tier;
        if channel_tier == DeviceTier::Unknown {
            continue;
        }
        let channel_rank = channel_tier.rank().unwrap_or(3);
        let veto_rank = veto_tier.rank().unwrap_or(3);
        if channel_rank < veto_rank {
            veto_tier = channel_tier;
        }
    }

    let mut tier = tier_from_score(score);
    let before_veto = tier;
    tier = min_known_tier(tier, veto_tier);
    if tier != before_veto {
        flags.insert(ProfileFlags::CONSERVATIVE_VETO);
        add_reason(
            &mut reasons,
            ProfileReason::ConservativeVeto {
                channel: strongest_veto_channel(&evidence, veto_tier),
                tier: veto_tier,
            },
        );
        score = match tier {
            DeviceTier::Low => LOW_SCORE_MAX.min(score),
            DeviceTier::Mid => MID_SCORE_MAX.min(score),
            DeviceTier::High => score,
            DeviceTier::Unknown => 0,
        };
    }

    // Confidence: coverage plus conflict penalties.
    let mut confidence = weight_total.min(100) as u8;
    let conflict_count = reasons
        .iter()
        .filter(|r| {
            matches!(
                r,
                ProfileReason::ForgerySuspected { .. } | ProfileReason::ReportTampered { .. }
            )
        })
        .count();
    confidence = confidence.saturating_sub((conflict_count as u8).saturating_mul(15));
    if conflict_count > 0 {
        confidence = confidence.max(10);
    }

    DeviceProfile {
        key,
        tier,
        quality: tier.recommended_quality(),
        score,
        confidence,
        flags,
        reasons,
    }
}

fn blend_optional(values: &[u16], weights: &[f32]) -> Option<u16> {
    if values.is_empty() {
        return None;
    }
    if values.len() == 1 {
        return Some(values[0]);
    }
    let mut sum = 0.0_f32;
    let mut weight_sum = 0.0_f32;
    for (value, weight) in values.iter().zip(weights.iter()) {
        sum += f32::from(*value) * weight;
        weight_sum += weight;
    }
    Some((sum / weight_sum).round() as u16)
}

fn strongest_veto_channel(evidence: &[Evidence], veto_tier: DeviceTier) -> ChannelKind {
    evidence
        .iter()
        .filter(|e| e.channel != ChannelKind::Model && e.tier == veto_tier)
        .min_by_key(|e| e.score)
        .map(|e| e.channel)
        .unwrap_or(ChannelKind::Board)
}

fn inspect_claim(
    claim: &CapabilityClaim,
    text_tiers: &[(ChannelKind, DeviceTier, String)],
    reasons: &mut Vec<ProfileReason>,
    flags: &mut ProfileFlags,
) {
    let source = if claim.source.trim().is_empty() {
        "<unnamed-claim>".to_owned()
    } else {
        bounded_text(&claim.source)
    };

    if let Some(score) = claim.performance_score
        && score > 1000
    {
        reject(
            reasons,
            "claim.performance_score",
            format!("{source}: score {score} outside 0..=1000"),
        );
        flags.insert(ProfileFlags::TAMPERED_REPORT);
    }
    if let Some(cores) = claim.cpu_cores
        && !(1..=256).contains(&cores)
    {
        reject(
            reasons,
            "claim.cpu_cores",
            format!("{source}: implausible {cores}"),
        );
        flags.insert(ProfileFlags::TAMPERED_REPORT);
    }
    if let Some(bytes) = claim.memory_bytes
        && !(MIN_MEMORY_BYTES..=MAX_MEMORY_BYTES).contains(&bytes)
    {
        reject(
            reasons,
            "claim.memory_bytes",
            format!("{source}: implausible {bytes}"),
        );
        flags.insert(ProfileFlags::TAMPERED_REPORT);
    }
    if let Some(dim) = claim.max_texture_dimension
        && !(64..=131_072).contains(&dim)
    {
        reject(
            reasons,
            "claim.max_texture_dimension",
            format!("{source}: implausible {dim}"),
        );
        flags.insert(ProfileFlags::TAMPERED_REPORT);
    }

    // Cross-check a claimed GPU name against the independent channel tiers.
    if let Some(gpu_name) = &claim.gpu_name
        && let Some(entry) = match_table(gpu_name, GPU_TABLE)
    {
        let physical_low = text_tiers.iter().any(|(kind, tier, _)| {
            matches!(kind, ChannelKind::Board | ChannelKind::Gpu) && *tier == DeviceTier::Low
        });
        if entry.tier == DeviceTier::High && physical_low {
            flags.insert(ProfileFlags::TAMPERED_REPORT);
            add_reason(
                reasons,
                ProfileReason::ReportTampered {
                    source: source.clone(),
                    detail: format!(
                        "claim GPU '{}' implies high tier but physical platform evidence is low",
                        bounded_text(gpu_name)
                    ),
                },
            );
        }
    }

    // Cross-check a claimed tier/score against the best physical evidence.
    let physical_best = text_tiers
        .iter()
        .filter(|(kind, _, _)| {
            matches!(
                kind,
                ChannelKind::Gpu | ChannelKind::Board | ChannelKind::CpuCore
            )
        })
        .filter_map(|(_, tier, _)| tier.rank())
        .max()
        .map(|rank| match rank {
            0 => DeviceTier::Low,
            1 => DeviceTier::Mid,
            _ => DeviceTier::High,
        })
        .unwrap_or(DeviceTier::Unknown);

    let claimed = claim.claimed_tier.or_else(|| {
        claim
            .performance_score
            .filter(|s| *s <= 1000)
            .map(|s| tier_from_score(s as u16))
    });

    // A claim of the flagship tier against low-end physical evidence is the
    // tampering signature; rank arithmetic is avoided to keep the rule explicit.
    if claimed == Some(DeviceTier::High) && physical_best == DeviceTier::Low {
        flags.insert(ProfileFlags::TAMPERED_REPORT);
        let claimed_label = claimed.map(DeviceTier::as_str).unwrap_or("unknown");
        add_reason(
            reasons,
            ProfileReason::ReportTampered {
                source,
                detail: format!(
                    "claim reports {claimed_label} but independent physical evidence is {}",
                    physical_best.as_str()
                ),
            },
        );
    }
}

fn detect_identity_conflicts(
    text_tiers: &[(ChannelKind, DeviceTier, String)],
    reasons: &mut Vec<ProfileReason>,
    flags: &mut ProfileFlags,
) {
    let tier_of = |kind: ChannelKind| -> Option<DeviceTier> {
        text_tiers
            .iter()
            .find(|(k, _, _)| *k == kind)
            .map(|(_, tier, _)| *tier)
    };

    let model = tier_of(ChannelKind::Model);
    let board = tier_of(ChannelKind::Board);
    let gpu = tier_of(ChannelKind::Gpu);

    // Forged marketing identity: a flagship model string on a low board.
    if matches!(
        (model, board),
        (Some(DeviceTier::High), Some(DeviceTier::Low))
    ) {
        flags.insert(ProfileFlags::FORGERY_SUSPECTED);
        add_reason(
            reasons,
            ProfileReason::ForgerySuspected {
                detail: "marketing model implies high tier but board/platform implies low tier"
                    .to_owned(),
            },
        );
    }

    // Tampered GPU report: flagship GPU name on a low board.
    if matches!(
        (gpu, board),
        (Some(DeviceTier::High), Some(DeviceTier::Low))
    ) {
        flags.insert(ProfileFlags::TAMPERED_REPORT);
        add_reason(
            reasons,
            ProfileReason::ReportTampered {
                source: String::from("gpu-adapter"),
                detail: "GPU name implies high tier but board/platform implies low tier".to_owned(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signals::{CapabilityClaim, CpuInfo, GpuInfo, MemoryInfo};

    fn low_device() -> DeviceSignals {
        let mut signals = DeviceSignals::empty();
        signals.identity.model = Some("Redmi 7A".into());
        signals.identity.board = Some("msm8917".into());
        signals.identity.manufacturer = Some("Xiaomi".into());
        signals.identity.abi = Some("armv7l".into());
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

    #[test]
    fn coherent_low_device_classifies_low() {
        let profile = evaluate(&low_device());
        assert_eq!(
            profile.tier,
            DeviceTier::Low,
            "reasons: {:?}",
            profile.reasons
        );
        assert_eq!(profile.quality, QualityLevel::Low);
        assert!(profile.score <= LOW_SCORE_MAX);
        assert!(profile.confidence >= 80);
    }

    #[test]
    fn forged_flagship_model_on_low_hardware_stays_low() {
        let mut signals = low_device();
        signals.identity.model = Some("SM-S928B".into()); // Galaxy S24 Ultra
        let profile = evaluate(&signals);
        assert_eq!(
            profile.tier,
            DeviceTier::Low,
            "reasons: {:?}",
            profile.reasons
        );
        assert!(profile.flags.contains(ProfileFlags::FORGERY_SUSPECTED));
        assert!(!profile.quality.as_str().is_empty());
    }

    fn mid_device() -> DeviceSignals {
        let mut signals = DeviceSignals::empty();
        signals.identity.model = Some("Redmi Note 11".into());
        signals.identity.board = Some("sm6225".into());
        signals.identity.abi = Some("arm64-v8a".into());
        signals.cpu = CpuInfo {
            logical_cores: Some(8),
            max_freq_mhz: Some(2400),
            part: Some("Cortex-A76".into()),
        };
        signals.memory = MemoryInfo {
            total_bytes: Some(6 * 1024 * 1024 * 1024),
            available_bytes: None,
        };
        signals.gpu = Some(GpuInfo::new("Adreno 610"));
        signals
    }

    fn high_device() -> DeviceSignals {
        let mut signals = DeviceSignals::empty();
        signals.identity.model = Some("SM-S918B".into()); // Galaxy S23 Ultra
        signals.identity.board = Some("sm8550".into());
        signals.identity.abi = Some("arm64-v8a".into());
        signals.cpu = CpuInfo {
            logical_cores: Some(8),
            max_freq_mhz: Some(3360),
            part: Some("Cortex-X3".into()),
        };
        signals.memory = MemoryInfo {
            total_bytes: Some(12 * 1024 * 1024 * 1024),
            available_bytes: None,
        };
        signals.gpu = Some(GpuInfo::new("Adreno (TM) 740"));
        signals
    }

    #[test]
    fn coherent_mid_device_classifies_mid() {
        let profile = evaluate(&mid_device());
        assert_eq!(
            profile.tier,
            DeviceTier::Mid,
            "reasons: {:?}",
            profile.reasons
        );
        assert_eq!(profile.quality, QualityLevel::Medium);
        assert!(((LOW_SCORE_MAX + 1)..=MID_SCORE_MAX).contains(&profile.score));
    }

    #[test]
    fn coherent_high_device_classifies_high() {
        let profile = evaluate(&high_device());
        assert_eq!(
            profile.tier,
            DeviceTier::High,
            "reasons: {:?}",
            profile.reasons
        );
        assert_eq!(profile.quality, QualityLevel::High);
        assert!(profile.score > MID_SCORE_MAX);
        assert!(!profile.flags.contains(ProfileFlags::CONSERVATIVE_VETO));
    }

    #[test]
    fn high_gpu_but_tiny_ram_is_vetoed_to_low() {
        let mut signals = high_device();
        signals.memory.total_bytes = Some(2 * 1024 * 1024 * 1024);
        let profile = evaluate(&signals);
        assert_eq!(
            profile.tier,
            DeviceTier::Low,
            "reasons: {:?}",
            profile.reasons
        );
        assert!(profile.flags.contains(ProfileFlags::CONSERVATIVE_VETO));
    }

    #[test]
    fn tampered_high_gpu_report_on_low_board_stays_low() {
        let mut signals = low_device();
        signals.gpu = Some(GpuInfo::new("Adreno (TM) 740"));
        let profile = evaluate(&signals);
        assert_eq!(
            profile.tier,
            DeviceTier::Low,
            "reasons: {:?}",
            profile.reasons
        );
        assert!(profile.flags.contains(ProfileFlags::TAMPERED_REPORT));
    }

    #[test]
    fn absurd_claim_values_are_rejected_not_panicked() {
        let mut signals = low_device();
        let mut claim = CapabilityClaim::new("vendor-report");
        claim.claimed_tier = Some(DeviceTier::High);
        claim.performance_score = Some(u32::MAX);
        claim.cpu_cores = Some(1024);
        claim.memory_bytes = Some(u64::MAX);
        claim.gpu_name = Some("Adreno 740".into());
        signals.push_claim(claim);
        let profile = evaluate(&signals);
        assert_eq!(profile.tier, DeviceTier::Low);
        assert!(profile.flags.contains(ProfileFlags::TAMPERED_REPORT));
        assert!(profile
            .reasons
            .iter()
            .any(|r| matches!(r, ProfileReason::ValueRejected { .. })));
    }

    #[test]
    fn no_evidence_is_unknown() {
        let profile = evaluate(&DeviceSignals::empty());
        assert_eq!(profile.tier, DeviceTier::Unknown);
        assert_eq!(profile.confidence, 0);
        assert!(profile
            .reasons
            .contains(&ProfileReason::InsufficientEvidence));
        assert_eq!(profile.quality, QualityLevel::Low);
    }

    #[test]
    fn high_claim_alone_cannot_promote_empty_signals() {
        let mut signals = DeviceSignals::empty();
        let mut claim = CapabilityClaim::new("spoofed");
        claim.claimed_tier = Some(DeviceTier::High);
        claim.performance_score = Some(999);
        signals.push_claim(claim);
        let profile = evaluate(&signals);
        assert_eq!(profile.tier, DeviceTier::Unknown);
    }

    #[test]
    fn evaluation_is_deterministic() {
        let signals = low_device();
        let first = evaluate(&signals);
        for _ in 0..100 {
            assert_eq!(evaluate(&signals), first);
        }
    }
}
