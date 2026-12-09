//! Embedded, deterministic device knowledge base.
//!
//! The tables are intentionally small and conservative: they cover the
//! low-end Android SoCs/GPUs that trigger the quality misclassification
//! incident, plus common mid/high mobile parts and representative desktop
//! GPUs. Matching is pure (no I/O, no randomness) and always chooses the
//! most specific pattern, so conclusions never depend on `HashMap` iteration
//! order.

use crate::signals::normalize_text;
use crate::tier::DeviceTier;

/// Which kind of identifier a table entry describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    /// GPU adapter name (highest-weight graphics evidence).
    Gpu,
    /// `SoC` / board / platform identifier (e.g. `mt6739`, `sm8550`).
    Board,
    /// Marketing model name (easiest to forge; low trust alone).
    Model,
    /// CPU core microarchitecture (e.g. `Cortex-A53`, `Cortex-X3`).
    CpuCore,
}

/// One knowledge-base row.
#[derive(Debug, Clone, Copy)]
pub struct TableEntry {
    /// Normalized pattern matched with token boundaries.
    pub pattern: &'static str,
    /// Which identifier namespace this row belongs to.
    pub kind: MatchKind,
    /// Ground-truth tier for hardware carrying this identifier.
    pub tier: DeviceTier,
    /// Baseline capability score in `0..=1000` used by the fusion scorer.
    pub score: u16,
}

const fn entry(pattern: &'static str, kind: MatchKind, tier: DeviceTier, score: u16) -> TableEntry {
    TableEntry {
        pattern,
        kind,
        tier,
        score,
    }
}

/// GPU adapter table, ordered roughly low → high.
pub const GPU_TABLE: &[TableEntry] = &[
    // --- Low-end / legacy GPUs -------------------------------------------
    entry("mali 400", MatchKind::Gpu, DeviceTier::Low, 120),
    entry("mali 450", MatchKind::Gpu, DeviceTier::Low, 140),
    entry("mali t720", MatchKind::Gpu, DeviceTier::Low, 160),
    entry("mali t820", MatchKind::Gpu, DeviceTier::Low, 180),
    entry("mali t760", MatchKind::Gpu, DeviceTier::Low, 210),
    entry("powervr sgx544", MatchKind::Gpu, DeviceTier::Low, 110),
    entry("powervr sgx540", MatchKind::Gpu, DeviceTier::Low, 100),
    entry("ge8320", MatchKind::Gpu, DeviceTier::Low, 170),
    entry("ge8300", MatchKind::Gpu, DeviceTier::Low, 150),
    entry("adreno 304", MatchKind::Gpu, DeviceTier::Low, 100),
    entry("adreno 305", MatchKind::Gpu, DeviceTier::Low, 120),
    entry("adreno 306", MatchKind::Gpu, DeviceTier::Low, 130),
    entry("adreno 308", MatchKind::Gpu, DeviceTier::Low, 170),
    entry("adreno 309", MatchKind::Gpu, DeviceTier::Low, 150),
    entry("adreno 405", MatchKind::Gpu, DeviceTier::Low, 190),
    entry("adreno 418", MatchKind::Gpu, DeviceTier::Low, 240),
    entry("adreno 504", MatchKind::Gpu, DeviceTier::Low, 220),
    entry(
        "intel hd graphics 4000",
        MatchKind::Gpu,
        DeviceTier::Low,
        120,
    ),
    entry(
        "intel hd graphics 4600",
        MatchKind::Gpu,
        DeviceTier::Low,
        150,
    ),
    entry(
        "intel hd graphics 520",
        MatchKind::Gpu,
        DeviceTier::Low,
        200,
    ),
    entry(
        "intel hd graphics 530",
        MatchKind::Gpu,
        DeviceTier::Low,
        220,
    ),
    entry(
        "intel hd graphics 620",
        MatchKind::Gpu,
        DeviceTier::Low,
        240,
    ),
    entry(
        "intel uhd graphics 610",
        MatchKind::Gpu,
        DeviceTier::Low,
        230,
    ),
    entry(
        "intel uhd graphics 630",
        MatchKind::Gpu,
        DeviceTier::Low,
        270,
    ),
    // --- Mid-range GPUs ----------------------------------------------------
    entry("adreno 505", MatchKind::Gpu, DeviceTier::Mid, 330),
    entry("adreno 506", MatchKind::Gpu, DeviceTier::Mid, 360),
    entry("adreno 508", MatchKind::Gpu, DeviceTier::Mid, 400),
    entry("adreno 509", MatchKind::Gpu, DeviceTier::Mid, 420),
    entry("adreno 512", MatchKind::Gpu, DeviceTier::Mid, 430),
    entry("adreno 610", MatchKind::Gpu, DeviceTier::Mid, 430),
    entry("adreno 612", MatchKind::Gpu, DeviceTier::Mid, 470),
    entry("adreno 616", MatchKind::Gpu, DeviceTier::Mid, 480),
    entry("adreno 618", MatchKind::Gpu, DeviceTier::Mid, 520),
    entry("adreno 620", MatchKind::Gpu, DeviceTier::Mid, 560),
    entry("adreno 710", MatchKind::Gpu, DeviceTier::Mid, 600),
    entry("mali g51", MatchKind::Gpu, DeviceTier::Mid, 320),
    entry("mali g52", MatchKind::Gpu, DeviceTier::Mid, 380),
    entry("mali g57", MatchKind::Gpu, DeviceTier::Mid, 470),
    entry("mali g68", MatchKind::Gpu, DeviceTier::Mid, 520),
    entry("mali g76", MatchKind::Gpu, DeviceTier::Mid, 520),
    entry("mali g77", MatchKind::Gpu, DeviceTier::High, 660),
    entry("mali g78", MatchKind::Gpu, DeviceTier::High, 700),
    entry("intel iris xe", MatchKind::Gpu, DeviceTier::Mid, 520),
    entry(
        "intel uhd graphics 770",
        MatchKind::Gpu,
        DeviceTier::Mid,
        480,
    ),
    entry("geforce gtx 1050", MatchKind::Gpu, DeviceTier::Mid, 420),
    entry("geforce gtx 1060", MatchKind::Gpu, DeviceTier::High, 680),
    entry("radeon rx 560", MatchKind::Gpu, DeviceTier::Mid, 400),
    entry("radeon rx 580", MatchKind::Gpu, DeviceTier::Mid, 560),
    // --- High-end GPUs -----------------------------------------------------
    entry("adreno 630", MatchKind::Gpu, DeviceTier::High, 680),
    entry("adreno 640", MatchKind::Gpu, DeviceTier::High, 720),
    entry("adreno 650", MatchKind::Gpu, DeviceTier::High, 760),
    entry("adreno 660", MatchKind::Gpu, DeviceTier::High, 780),
    entry("adreno 680", MatchKind::Gpu, DeviceTier::High, 800),
    entry("adreno 690", MatchKind::Gpu, DeviceTier::High, 820),
    entry("adreno 725", MatchKind::Gpu, DeviceTier::High, 720),
    entry("adreno 730", MatchKind::Gpu, DeviceTier::High, 780),
    entry("adreno 735", MatchKind::Gpu, DeviceTier::High, 800),
    entry("adreno 740", MatchKind::Gpu, DeviceTier::High, 880),
    entry("adreno 750", MatchKind::Gpu, DeviceTier::High, 920),
    entry("adreno 830", MatchKind::Gpu, DeviceTier::High, 960),
    entry("mali g710", MatchKind::Gpu, DeviceTier::High, 780),
    entry("mali g715", MatchKind::Gpu, DeviceTier::High, 840),
    entry("mali g720", MatchKind::Gpu, DeviceTier::High, 900),
    entry("immortalis g715", MatchKind::Gpu, DeviceTier::High, 860),
    entry("immortalis g720", MatchKind::Gpu, DeviceTier::High, 920),
    entry("apple m1", MatchKind::Gpu, DeviceTier::High, 820),
    entry("apple m2", MatchKind::Gpu, DeviceTier::High, 880),
    entry("apple m3", MatchKind::Gpu, DeviceTier::High, 920),
    entry("apple m4", MatchKind::Gpu, DeviceTier::High, 960),
    entry("apple a15", MatchKind::Gpu, DeviceTier::High, 800),
    entry("apple a16", MatchKind::Gpu, DeviceTier::High, 860),
    entry("apple a17", MatchKind::Gpu, DeviceTier::High, 900),
    entry("apple a18", MatchKind::Gpu, DeviceTier::High, 940),
    entry("geforce rtx 20", MatchKind::Gpu, DeviceTier::High, 760),
    entry("geforce rtx 30", MatchKind::Gpu, DeviceTier::High, 850),
    entry("geforce rtx 40", MatchKind::Gpu, DeviceTier::High, 930),
    entry("geforce rtx 50", MatchKind::Gpu, DeviceTier::High, 970),
    entry("radeon rx 6", MatchKind::Gpu, DeviceTier::High, 820),
    entry("radeon rx 7", MatchKind::Gpu, DeviceTier::High, 900),
];

/// `SoC` / board / platform table.
pub const BOARD_TABLE: &[TableEntry] = &[
    // --- Low-end MediaTek --------------------------------------------------
    entry("mt6580", MatchKind::Board, DeviceTier::Low, 110),
    entry("mt6735", MatchKind::Board, DeviceTier::Low, 130),
    entry("mt6737", MatchKind::Board, DeviceTier::Low, 150),
    entry("mt6739", MatchKind::Board, DeviceTier::Low, 160),
    entry("mt6761", MatchKind::Board, DeviceTier::Low, 190),
    entry("mt6762", MatchKind::Board, DeviceTier::Low, 210),
    entry("mt6765", MatchKind::Board, DeviceTier::Low, 230),
    entry("mt6739w", MatchKind::Board, DeviceTier::Low, 160),
    // --- Low-end Qualcomm --------------------------------------------------
    entry("msm8909", MatchKind::Board, DeviceTier::Low, 100),
    entry("msm8916", MatchKind::Board, DeviceTier::Low, 130),
    entry("msm8917", MatchKind::Board, DeviceTier::Low, 170),
    entry("msm8937", MatchKind::Board, DeviceTier::Low, 210),
    entry("msm8940", MatchKind::Board, DeviceTier::Low, 220),
    entry("msm8953", MatchKind::Board, DeviceTier::Mid, 330),
    entry("sdm429", MatchKind::Board, DeviceTier::Low, 200),
    entry("sdm439", MatchKind::Board, DeviceTier::Low, 240),
    entry("sm4250", MatchKind::Board, DeviceTier::Low, 260),
    // --- Low-end Unisoc / Spreadtrum --------------------------------------
    entry("sc9832", MatchKind::Board, DeviceTier::Low, 120),
    entry("sc9832e", MatchKind::Board, DeviceTier::Low, 130),
    entry("sc9863", MatchKind::Board, DeviceTier::Low, 200),
    entry("sc9863a", MatchKind::Board, DeviceTier::Low, 210),
    entry("ums312", MatchKind::Board, DeviceTier::Low, 220),
    entry("t606", MatchKind::Board, DeviceTier::Mid, 320),
    // --- Mid-range MediaTek ------------------------------------------------
    entry("mt6768", MatchKind::Board, DeviceTier::Mid, 380),
    entry("mt6769", MatchKind::Board, DeviceTier::Mid, 400),
    entry("mt6785", MatchKind::Board, DeviceTier::Mid, 470),
    entry("mt6789", MatchKind::Board, DeviceTier::Mid, 500),
    entry("mt6833", MatchKind::Board, DeviceTier::Mid, 480),
    entry("mt6853", MatchKind::Board, DeviceTier::Mid, 500),
    entry("mt6877", MatchKind::Board, DeviceTier::Mid, 580),
    // --- Mid-range Qualcomm -----------------------------------------------
    entry("sdm660", MatchKind::Board, DeviceTier::Mid, 420),
    entry("sdm636", MatchKind::Board, DeviceTier::Mid, 380),
    entry("sdm665", MatchKind::Board, DeviceTier::Mid, 430),
    entry("sm6115", MatchKind::Board, DeviceTier::Mid, 420),
    entry("sm6125", MatchKind::Board, DeviceTier::Mid, 440),
    entry("sm6225", MatchKind::Board, DeviceTier::Mid, 450),
    entry("sm6375", MatchKind::Board, DeviceTier::Mid, 540),
    entry("sm6450", MatchKind::Board, DeviceTier::Mid, 580),
    // --- High-end MediaTek -------------------------------------------------
    entry("mt6983", MatchKind::Board, DeviceTier::High, 800),
    entry("mt6985", MatchKind::Board, DeviceTier::High, 860),
    entry("mt6989", MatchKind::Board, DeviceTier::High, 920),
    entry("mt6991", MatchKind::Board, DeviceTier::High, 960),
    // --- High-end Qualcomm -------------------------------------------------
    entry("sm8250", MatchKind::Board, DeviceTier::High, 760),
    entry("sm8350", MatchKind::Board, DeviceTier::High, 800),
    entry("sm8450", MatchKind::Board, DeviceTier::High, 840),
    entry("sm8550", MatchKind::Board, DeviceTier::High, 880),
    entry("sm8650", MatchKind::Board, DeviceTier::High, 920),
    entry("sm8750", MatchKind::Board, DeviceTier::High, 970),
    // --- High-end Apple (board/identifiers seen by some backends) ----------
    entry("t8101", MatchKind::Board, DeviceTier::High, 880),
    entry("t8112", MatchKind::Board, DeviceTier::High, 920),
    entry("t8120", MatchKind::Board, DeviceTier::High, 960),
];

/// Marketing model table.
///
/// Model strings are spoofable, so matches here carry little weight and are
/// always cross-checked against board/GPU evidence.
pub const MODEL_TABLE: &[TableEntry] = &[
    // Low-end Samsung A / Galaxy lines.
    entry("sm-a01", MatchKind::Model, DeviceTier::Low, 150),
    entry("sm-a02", MatchKind::Model, DeviceTier::Low, 170),
    entry("sm-a022", MatchKind::Model, DeviceTier::Low, 180),
    entry("sm-a03", MatchKind::Model, DeviceTier::Low, 200),
    entry("sm-a035", MatchKind::Model, DeviceTier::Low, 210),
    entry("sm-a10", MatchKind::Model, DeviceTier::Low, 160),
    entry("sm-a11", MatchKind::Model, DeviceTier::Low, 180),
    entry("sm-a12", MatchKind::Model, DeviceTier::Low, 220),
    entry("sm-a13", MatchKind::Model, DeviceTier::Low, 250),
    entry("galaxy a03", MatchKind::Model, DeviceTier::Low, 200),
    entry("galaxy a12", MatchKind::Model, DeviceTier::Low, 220),
    // Low-end Xiaomi/Redmi lines.
    entry("redmi 7a", MatchKind::Model, DeviceTier::Low, 160),
    entry("redmi 8a", MatchKind::Model, DeviceTier::Low, 180),
    entry("redmi 9a", MatchKind::Model, DeviceTier::Low, 210),
    entry("redmi 9c", MatchKind::Model, DeviceTier::Low, 220),
    entry("redmi a1", MatchKind::Model, DeviceTier::Low, 190),
    entry("redmi a2", MatchKind::Model, DeviceTier::Low, 210),
    entry("redmi note 7", MatchKind::Model, DeviceTier::Mid, 380),
    entry("redmi note 8", MatchKind::Model, DeviceTier::Mid, 420),
    entry("redmi note 11", MatchKind::Model, DeviceTier::Mid, 450),
    entry("redmi note 12", MatchKind::Model, DeviceTier::Mid, 500),
    // High-end Samsung S / Note lines (common forgery candidates).
    entry("sm-s908", MatchKind::Model, DeviceTier::High, 840),
    entry("sm-s911", MatchKind::Model, DeviceTier::High, 860),
    entry("sm-s918", MatchKind::Model, DeviceTier::High, 880),
    entry("sm-s921", MatchKind::Model, DeviceTier::High, 900),
    entry("sm-s928", MatchKind::Model, DeviceTier::High, 920),
    entry("sm-s938", MatchKind::Model, DeviceTier::High, 950),
    entry("galaxy s23 ultra", MatchKind::Model, DeviceTier::High, 880),
    entry("galaxy s24 ultra", MatchKind::Model, DeviceTier::High, 920),
    entry("galaxy s25 ultra", MatchKind::Model, DeviceTier::High, 960),
    // High-end Apple phones.
    entry("iphone 13", MatchKind::Model, DeviceTier::High, 800),
    entry("iphone 14", MatchKind::Model, DeviceTier::High, 850),
    entry("iphone 15", MatchKind::Model, DeviceTier::High, 900),
    entry("iphone 16", MatchKind::Model, DeviceTier::High, 940),
];

/// CPU core microarchitecture table.
pub const CPU_CORE_TABLE: &[TableEntry] = &[
    entry("cortex-a53", MatchKind::CpuCore, DeviceTier::Low, 160),
    entry("cortex-a55", MatchKind::CpuCore, DeviceTier::Low, 260),
    entry("cortex-a57", MatchKind::CpuCore, DeviceTier::Low, 200),
    entry("cortex-a72", MatchKind::CpuCore, DeviceTier::Mid, 340),
    entry("cortex-a73", MatchKind::CpuCore, DeviceTier::Mid, 380),
    entry("cortex-a75", MatchKind::CpuCore, DeviceTier::Mid, 420),
    entry("cortex-a76", MatchKind::CpuCore, DeviceTier::Mid, 500),
    entry("cortex-a77", MatchKind::CpuCore, DeviceTier::Mid, 560),
    entry("cortex-a78", MatchKind::CpuCore, DeviceTier::High, 680),
    entry("cortex-a710", MatchKind::CpuCore, DeviceTier::High, 740),
    entry("cortex-a715", MatchKind::CpuCore, DeviceTier::High, 800),
    entry("cortex-a720", MatchKind::CpuCore, DeviceTier::High, 860),
    entry("cortex-x1", MatchKind::CpuCore, DeviceTier::High, 720),
    entry("cortex-x2", MatchKind::CpuCore, DeviceTier::High, 780),
    entry("cortex-x3", MatchKind::CpuCore, DeviceTier::High, 860),
    entry("cortex-x4", MatchKind::CpuCore, DeviceTier::High, 920),
    entry("cortex-x925", MatchKind::CpuCore, DeviceTier::High, 970),
];

/// Finds the most specific matching entry in `table` for `raw_text`.
///
/// Matching is token-boundary aware on the normalized form so that
/// `"adreno 610"` does not match inside `"adreno 6100"`. Among matches the
/// longest pattern wins; ties keep the first table entry (stable order).
pub fn match_table<'a>(raw_text: &str, table: &'a [TableEntry]) -> Option<&'a TableEntry> {
    let haystack = canonical_match_text(raw_text);
    if haystack.is_empty() {
        return None;
    }
    let mut best: Option<&TableEntry> = None;
    for candidate in table {
        let pattern = canonical_match_text(candidate.pattern);
        if pattern_matches(&haystack, &pattern) {
            let replace = match best {
                None => true,
                Some(current) => candidate.pattern.len() > current.pattern.len(),
            };
            if replace {
                best = Some(candidate);
            }
        }
    }
    best
}

/// Normalizes text for matching and drops the trademark filler token `tm`
/// (GPU names frequently contain `Adreno (TM) 740`).
fn canonical_match_text(raw: &str) -> String {
    normalize_text(raw)
        .split_whitespace()
        .filter(|token| *token != "tm")
        .collect::<Vec<_>>()
        .join(" ")
}

/// Token-boundary substring match against an already-normalized haystack.
fn pattern_matches(haystack: &str, pattern: &str) -> bool {
    if pattern.is_empty() || pattern.len() > haystack.len() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(pattern) {
        let at = start + rel;
        let before_ok = at == 0 || !is_alnum_byte(haystack.as_bytes()[at - 1]);
        let after = at + pattern.len();
        // A non-alphanumeric boundary always matches. An alphabetic continuation
        // is accepted as a model/variant suffix (e.g. pattern `sm s928` inside
        // `sm s928b` or `mali g52` inside `mali g52mc2`). A digit continuation
        // is rejected so `adreno 610` cannot match `adreno 6100`.
        let after_byte = haystack.as_bytes().get(after).copied();
        let after_ok = match after_byte {
            None => true,
            Some(byte) => !is_alnum_byte(byte) || byte.is_ascii_alphabetic(),
        };
        if before_ok && after_ok {
            return true;
        }
        start = at + 1;
    }
    false
}

const fn is_alnum_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// Looks up an identifier across all tables and returns every match (a string
/// may legitimately identify both a board and a model family).
pub fn lookup_all(raw_text: &str) -> Vec<TableEntry> {
    let mut matches = Vec::new();
    for table in [GPU_TABLE, BOARD_TABLE, MODEL_TABLE, CPU_CORE_TABLE] {
        if let Some(entry) = match_table(raw_text, table) {
            matches.push(*entry);
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_canonical_low_devices() {
        let gpu = match_table("Adreno (TM) 308", GPU_TABLE).unwrap();
        assert_eq!(gpu.tier, DeviceTier::Low);
        let board = match_table("mt6739", BOARD_TABLE).unwrap();
        assert_eq!(board.tier, DeviceTier::Low);
        let model = match_table("Redmi 9A", MODEL_TABLE).unwrap();
        assert_eq!(model.tier, DeviceTier::Low);
    }

    #[test]
    fn matches_canonical_mid_and_high() {
        assert_eq!(
            match_table("Adreno 610", GPU_TABLE).unwrap().tier,
            DeviceTier::Mid
        );
        assert_eq!(
            match_table("SM-S918B", MODEL_TABLE).unwrap().tier,
            DeviceTier::High
        );
        assert_eq!(
            match_table("Adreno 740", GPU_TABLE).unwrap().tier,
            DeviceTier::High
        );
        assert_eq!(
            match_table("Cortex-X3", CPU_CORE_TABLE).unwrap().tier,
            DeviceTier::High
        );
    }

    #[test]
    fn token_boundaries_prevent_prefix_confusion() {
        // "adreno 610" must not claim the non-existent/other "adreno 6100".
        assert!(match_table("adreno 6100", GPU_TABLE).is_none_or(|e| e.pattern != "adreno 610"));
        // But a trailing vendor token is fine.
        assert_eq!(
            match_table("qualcomm adreno 740 vulkan", GPU_TABLE)
                .unwrap()
                .pattern,
            "adreno 740"
        );
    }

    #[test]
    fn longest_pattern_wins() {
        let entry = match_table("intel uhd graphics 630", GPU_TABLE).unwrap();
        assert_eq!(entry.pattern, "intel uhd graphics 630");
    }
}
