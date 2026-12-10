pub fn normalize_bus(text: &str) -> Option<String> {
    let parts: Vec<_> = text.split([':', '.']).collect();
    if parts.len() != 4
        || !matches!(parts[0].len(), 4 | 8)
        || parts[1].len() != 2
        || parts[2].len() != 2
        || parts[3].len() != 1
        || !parts
            .iter()
            .all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let function = u8::from_str_radix(parts[3], 16).ok()?;
    if function > 7 {
        return None;
    }
    Some(format!(
        "{:08x}:{}:{}.{}",
        u32::from_str_radix(parts[0], 16).ok()?,
        parts[1].to_ascii_lowercase(),
        parts[2].to_ascii_lowercase(),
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
}
