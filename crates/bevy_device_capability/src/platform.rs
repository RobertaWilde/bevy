//! Best-effort real platform collectors using only `std`.
//!
//! These read the same cheap OS sources any startup probe would use
//! (`/proc`, `sysfs`, Android `getprop`). Every read is fallible and the
//! detector wraps each source with a deadline, so a missing node or a hanging
//! property service degrades to "unknown" instead of blocking startup.

use std::fs;
#[cfg(target_os = "android")]
use std::process::Command;

use crate::signals::{
    CpuInfo, DeviceIdentity, MemoryInfo, OsKind, ProbeSource, SignalFragment, SourceError,
};

fn read_text(path: &str) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.replace('\0', ""))
}

fn parse_kb_value(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (name, rest) = line.split_once(':')?;
        if name.trim() != key {
            return None;
        }
        let number: String = rest
            .split_whitespace()
            .next()?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        number.parse::<u64>().ok()
    })
}

#[cfg(target_os = "android")]
fn getprop(key: &str) -> Option<String> {
    let output = Command::new("getprop").arg(key).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout);
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Maps well-known ARM CPU part ids (from `/proc/cpuinfo`) to core names the
/// knowledge base understands. Unknown ids are returned as `None` so the
/// numeric CPU channels still decide.
pub fn arm_cpu_part_name(part_hex: &str) -> Option<&'static str> {
    let normalized = part_hex.trim().to_ascii_lowercase();
    let id = normalized.strip_prefix("0x").unwrap_or(&normalized);
    Some(match id {
        "d03" => "Cortex-A53",
        "d04" => "Cortex-A35",
        "d05" => "Cortex-A55",
        "d07" => "Cortex-A57",
        "d08" => "Cortex-A72",
        "d09" => "Cortex-A73",
        "d0a" => "Cortex-A75",
        "d0b" => "Cortex-A76",
        "d0d" => "Cortex-A77",
        "d41" => "Cortex-A78",
        "d44" => "Cortex-X1",
        "d47" => "Cortex-A710",
        "d48" => "Cortex-X2",
        "d4d" => "Cortex-A715",
        "d4e" => "Cortex-X3",
        "d81" => "Cortex-A720",
        "d82" => "Cortex-X4",
        _ => return None,
    })
}

/// Collects device identity (model, board, ABI, OS).
#[derive(Debug, Default)]
pub struct IdentitySource;

impl IdentitySource {
    /// Creates the identity source.
    pub fn new() -> Self {
        Self
    }
}

impl ProbeSource for IdentitySource {
    fn name(&self) -> &str {
        "platform-identity"
    }

    fn collect(&self) -> Result<SignalFragment, SourceError> {
        let mut identity = DeviceIdentity {
            os: Some(OsKind::parse(std::env::consts::OS)),
            abi: Some(std::env::consts::ARCH.to_owned()),
            ..DeviceIdentity::default()
        };

        #[cfg(target_os = "android")]
        {
            identity.model = getprop("ro.product.model");
            identity.manufacturer = getprop("ro.product.manufacturer");
            identity.brand = getprop("ro.product.brand");
            identity.board = getprop("ro.board.platform").or_else(|| getprop("ro.product.board"));
            identity.hardware = getprop("ro.hardware");
            identity.soc = getprop("ro.soc.model").or_else(|| getprop("ro.boot.socmodel"));
            identity.os_version = getprop("ro.build.version.release");
            if let Some(abi) = getprop("ro.product.cpu.abi") {
                identity.abi = Some(abi);
            }
        }

        #[cfg(not(target_os = "android"))]
        {
            if let Some(os_release) = read_text("/etc/os-release")
                && let Some(version) = parse_os_release(&os_release, "VERSION")
            {
                identity.os_version = Some(version);
            }
            identity.model = read_text("/sys/class/dmi/id/product_name")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty() && s != "To Be Filled By O.E.M.");
            identity.board = read_text("/sys/devices/virtual/dmi/id/board_name")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            identity.manufacturer = read_text("/sys/class/dmi/id/sys_vendor")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            // A `/proc/cpuinfo` Hardware line often names the SoC/board.
            if let Some(cpuinfo) = read_text("/proc/cpuinfo") {
                if let Some(hardware) = parse_cpuinfo_field(&cpuinfo, "Hardware") {
                    identity.hardware = Some(hardware);
                }
                if identity.board.is_none()
                    && let Some(hardware) = parse_cpuinfo_field(&cpuinfo, "Hardware")
                {
                    identity.board = Some(hardware);
                }
            }
        }

        // OS/ABI are always known; whatever else we could read is attached.
        // Returning Ok with a partial fragment lets the evaluator decide from
        // the remaining channels instead of discarding the whole source.
        Ok(SignalFragment {
            identity: Some(identity),
            ..SignalFragment::default()
        })
    }
}

fn parse_os_release(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(value) = line.strip_prefix(&format!("{key}=")) {
            return Some(value.trim().trim_matches('"').to_owned());
        }
    }
    None
}

fn parse_cpuinfo_field(text: &str, field: &str) -> Option<String> {
    for line in text.lines() {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case(field)
        {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

/// Collects CPU core count, frequency and core microarchitecture.
#[derive(Debug, Default)]
pub struct CpuSource;

impl CpuSource {
    /// Creates the CPU source.
    pub fn new() -> Self {
        Self
    }
}

impl ProbeSource for CpuSource {
    fn name(&self) -> &str {
        "platform-cpu"
    }

    fn collect(&self) -> Result<SignalFragment, SourceError> {
        let mut cpu = CpuInfo {
            logical_cores: std::thread::available_parallelism()
                .ok()
                .map(|count| count.get() as u32)
                .filter(|count| *count > 0),
            ..CpuInfo::default()
        };

        if let Some(khz) = read_text("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
            .or_else(|| read_text("/sys/devices/system/cpu/cpu0/cpufreq/scaling_max_freq"))
            .and_then(|text| text.trim().parse::<u64>().ok())
        {
            cpu.max_freq_mhz = Some((khz / 1000) as u32);
        }

        if let Some(cpuinfo) = read_text("/proc/cpuinfo") {
            if cpu.max_freq_mhz.is_none()
                && let Some(mhz) = parse_cpuinfo_mhz(&cpuinfo)
            {
                cpu.max_freq_mhz = Some(mhz as u32);
            }
            if let Some(part_hex) = parse_cpuinfo_field(&cpuinfo, "CPU part")
                && let Some(name) = arm_cpu_part_name(&part_hex)
            {
                cpu.part = Some(name.to_owned());
            }
            if cpu.part.is_none()
                && let Some(model) = parse_cpuinfo_field(&cpuinfo, "model name")
            {
                cpu.part = Some(model);
            }
        }

        if cpu.logical_cores.is_none() && cpu.max_freq_mhz.is_none() && cpu.part.is_none() {
            return Err(SourceError::Unavailable(
                "cpu information unavailable".into(),
            ));
        }

        Ok(SignalFragment {
            cpu: Some(cpu),
            ..SignalFragment::default()
        })
    }
}

fn parse_cpuinfo_mhz(text: &str) -> Option<f64> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim() != "cpu MHz" {
            return None;
        }
        value.split_whitespace().next()?.parse::<f64>().ok()
    })
}

/// Collects total/available memory from `/proc/meminfo`.
#[derive(Debug, Default)]
pub struct MemorySource;

impl MemorySource {
    /// Creates the memory source.
    pub fn new() -> Self {
        Self
    }
}

impl ProbeSource for MemorySource {
    fn name(&self) -> &str {
        "platform-memory"
    }

    fn collect(&self) -> Result<SignalFragment, SourceError> {
        let meminfo = read_text("/proc/meminfo")
            .ok_or_else(|| SourceError::Unavailable("/proc/meminfo unavailable".into()))?;
        let total_kb = parse_kb_value(&meminfo, "MemTotal")
            .ok_or_else(|| SourceError::Invalid("MemTotal missing".into()))?;
        let available_kb = parse_kb_value(&meminfo, "MemAvailable");
        Ok(SignalFragment {
            memory: Some(MemoryInfo {
                total_bytes: Some(total_kb * 1024),
                available_bytes: available_kb.map(|kb| kb * 1024),
            }),
            ..SignalFragment::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm_part_mapping_known_ids() {
        assert_eq!(arm_cpu_part_name("0xd03"), Some("Cortex-A53"));
        assert_eq!(arm_cpu_part_name("0xD0B"), Some("Cortex-A76"));
        assert_eq!(arm_cpu_part_name("0xd4e"), Some("Cortex-X3"));
        assert_eq!(arm_cpu_part_name("0xffff"), None);
    }

    #[test]
    fn meminfo_parsing() {
        let sample = "MemTotal:       16384000 kB\nMemFree:         1000000 kB\nMemAvailable:    8000000 kB\n";
        assert_eq!(parse_kb_value(sample, "MemTotal"), Some(16_384_000));
        assert_eq!(parse_kb_value(sample, "MemAvailable"), Some(8_000_000));
        assert_eq!(parse_kb_value(sample, "Missing"), None);
    }

    #[test]
    fn cpu_source_does_not_panic_on_this_host() {
        let source = CpuSource::new();
        let _ = source.collect();
        let _ = IdentitySource::new().collect();
        let _ = MemorySource::new().collect();
    }
}
