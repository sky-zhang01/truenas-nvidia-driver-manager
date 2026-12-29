use serde::{Deserialize, Serialize};

use crate::codes::MAX_CLOCK_MHZ;

pub fn normalize_bus(text: &str) -> Option<String> {
    let (domain, rest) = text.split_once(':')?;
    let (bus, rest) = rest.split_once(':')?;
    let (device, func) = rest.split_once('.')?;
    if !matches!(domain.len(), 4 | 8)
        || bus.len() != 2
        || device.len() != 2
        || func.len() != 1
        || ![domain, bus, device, func]
            .iter()
            .all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let function = u8::from_str_radix(func, 16).ok()?;
    if function > 7 {
        return None;
    }
    Some(format!(
        "{:08x}:{}:{}.{}",
        u32::from_str_radix(domain, 16).ok()?,
        bus.to_ascii_lowercase(),
        device.to_ascii_lowercase(),
        function
    ))
}

pub fn parse_power(text: &str) -> Option<String> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || whole.len() > 7
        || fraction.len() > 3
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
        || text.ends_with('.')
    {
        return None;
    }
    let whole: u64 = whole.parse().ok()?;
    let fraction = fraction.trim_end_matches('0');
    if whole == 0 && fraction.is_empty() {
        return None;
    }
    Some(if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    })
}

/// Convert a decimal wattage string into exact milliwatts without floating-point arithmetic.
pub fn power_milliwatts(text: &str) -> Option<u64> {
    let canonical = parse_power(text)?;
    let (whole, frac) = canonical.split_once('.').unwrap_or((&canonical, ""));
    let whole = whole.parse::<u64>().ok()?;
    let frac = format!("{frac:0<3}").parse::<u64>().ok()?;
    whole.checked_mul(1000)?.checked_add(frac)
}

/// Bounded MHz clock lock range passed to `nvidia-smi -lgc` / `-lmc`.
/// `min == 0` permits idle downclocking while capping the maximum frequency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockRange {
    pub min: u32,
    pub max: u32,
}

impl ClockRange {
    pub fn valid(self) -> bool {
        self.max >= 1 && self.min <= self.max && self.max <= MAX_CLOCK_MHZ
    }

    pub fn arg_string(self) -> String {
        format!("{},{}", self.min, self.max)
    }
}

/// CUDA compute capability (`major.minor`) used to gate architecture-dependent clock locks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ComputeCap {
    pub major: u32,
    pub minor: u32,
}

impl ComputeCap {
    /// `-lgc` / `-rgc` requires Volta (SM 7.0) or newer.
    pub fn supports_gpu_locked_clocks(self) -> bool {
        self.major >= 7
    }

    /// `-lmc` / `-rmc` requires Ampere (SM 8.0) or newer.
    pub fn supports_memory_locked_clocks(self) -> bool {
        self.major >= 8
    }
}

impl std::fmt::Display for ComputeCap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

pub fn parse_compute_cap(text: &str) -> Option<ComputeCap> {
    let (major_s, minor_s) = text.split_once('.')?;
    if major_s.is_empty()
        || major_s.len() > 3
        || minor_s.is_empty()
        || minor_s.len() > 3
        || !major_s
            .bytes()
            .chain(minor_s.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let major: u32 = major_s.parse().ok()?;
    let minor: u32 = minor_s.parse().ok()?;
    if major == 0 {
        return None;
    }
    Some(ComputeCap { major, minor })
}

pub fn parse_clock_mhz(text: &str) -> Option<u32> {
    if text.is_empty() || text.len() > 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mhz: u32 = text.parse().ok()?;
    (mhz <= MAX_CLOCK_MHZ).then_some(mhz)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_identity_is_canonical_and_rejects_command_arguments() {
        assert_eq!(
            normalize_bus("0000:0A:00.0").as_deref(),
            Some("00000000:0a:00.0")
        );
        assert_eq!(
            normalize_bus("ffffffff:ff:ff.7").as_deref(),
            Some("ffffffff:ff:ff.7")
        );
        for invalid in [
            "",
            "-q",
            "000:01:00.0",
            "00000:01:00.0",
            "0000:1:00.0",
            "0000:01:0.0",
            "0000:01:00.00",
            "0000:01:00.8",
            "0000:01:00.g",
            "0000:01:0g.0",
            "0000:01:00.0:00",
            "0000:01:00:0",
            "0000.01:00.0",
            "0000:01.00.0",
            " 0000:01:00.0",
        ] {
            assert_eq!(normalize_bus(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn exact_power_values_have_a_bounded_positive_decimal_grammar() {
        for (input, expected) in [
            ("065.500", "65.5"),
            ("0.001", "0.001"),
            ("65.000", "65"),
            ("9999999.999", "9999999.999"),
        ] {
            assert_eq!(parse_power(input).as_deref(), Some(expected));
        }
        assert_eq!(power_milliwatts("65.5"), Some(65_500));
        assert_eq!(power_milliwatts("0.001"), Some(1));
        assert_eq!(power_milliwatts("150.00"), Some(150_000));
        assert_eq!(power_milliwatts("0"), None);
        for invalid in [
            "",
            "0",
            "0.000",
            "65.",
            "10000000",
            "65.0000",
            "-1",
            "NaN",
            "1e2",
            ".5",
            "65;bad",
            "[N/A]",
            "[Not Supported]",
            "65 W",
            "65.1.2",
        ] {
            assert_eq!(parse_power(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn clock_ranges_and_compute_capabilities_follow_architecture_and_bounds() {
        assert!(ClockRange { min: 0, max: 2100 }.valid());
        assert!(ClockRange {
            min: 1500,
            max: 1500
        }
        .valid());
        assert!(ClockRange {
            min: 0,
            max: MAX_CLOCK_MHZ
        }
        .valid());
        assert!(!ClockRange { min: 0, max: 0 }.valid());
        assert!(!ClockRange {
            min: 2000,
            max: 1500
        }
        .valid());
        assert!(!ClockRange {
            min: 0,
            max: MAX_CLOCK_MHZ + 1
        }
        .valid());

        let pascal = parse_compute_cap("6.1").unwrap();
        assert!(!pascal.supports_gpu_locked_clocks());
        assert!(!pascal.supports_memory_locked_clocks());
        let volta = parse_compute_cap("7.0").unwrap();
        assert!(volta.supports_gpu_locked_clocks());
        assert!(!volta.supports_memory_locked_clocks());
        let turing = parse_compute_cap("7.5").unwrap();
        assert!(turing.supports_gpu_locked_clocks());
        assert!(!turing.supports_memory_locked_clocks());
        let ampere = parse_compute_cap("8.0").unwrap();
        assert!(ampere.supports_gpu_locked_clocks());
        assert!(ampere.supports_memory_locked_clocks());
        let blackwell = parse_compute_cap("12.0").unwrap();
        assert!(blackwell.supports_gpu_locked_clocks());
        assert!(blackwell.supports_memory_locked_clocks());

        for bad in ["", "0.0", "8", "8.6.1", "-8.6", "[N/A]", " 8.6", "8.a"] {
            assert_eq!(parse_compute_cap(bad), None, "{bad}");
        }
        assert_eq!(parse_clock_mhz("0"), Some(0));
        assert_eq!(parse_clock_mhz("2100"), Some(2100));
        assert_eq!(parse_clock_mhz("100001"), None);
        assert_eq!(parse_clock_mhz("[N/A]"), None);
    }
}
