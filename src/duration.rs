//! Human-friendly durations such as `500ms`, `5s`, `1h30m` or `7d`.
//!
//! Hand-written instead of using `humantime`, which is flagged unmaintained
//! (RUSTSEC-2026-0542). See docs/decisions.md.

use std::time::Duration;

/// Parse a duration made of one or more `<integer><unit>` parts.
/// Units: `ms`, `s`, `m`, `h`, `d`, `w`. Whitespace between parts is allowed.
pub fn parse(input: &str) -> Result<Duration, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("empty duration".to_owned());
    }
    let mut total = Duration::ZERO;
    let mut rest = s;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return Err(format!("invalid duration {input:?}: expected a number"));
        }
        let n: u64 = rest[..digits]
            .parse()
            .map_err(|_| format!("invalid duration {input:?}: number too large"))?;
        rest = &rest[digits..];
        let unit_len = rest
            .find(|c: char| c.is_ascii_digit() || c.is_whitespace())
            .unwrap_or(rest.len());
        let unit = &rest[..unit_len];
        rest = rest[unit_len..].trim_start();
        let part = match unit {
            "ms" => Some(Duration::from_millis(n)),
            "s" => Some(Duration::from_secs(n)),
            "m" => n.checked_mul(60).map(Duration::from_secs),
            "h" => n.checked_mul(3_600).map(Duration::from_secs),
            "d" => n.checked_mul(86_400).map(Duration::from_secs),
            "w" => n.checked_mul(604_800).map(Duration::from_secs),
            "" => {
                return Err(format!(
                    "invalid duration {input:?}: missing unit after {n}"
                ));
            }
            other => {
                return Err(format!(
                    "invalid duration {input:?}: unknown unit {other:?}"
                ));
            }
        };
        total = part
            .and_then(|p| total.checked_add(p))
            .ok_or_else(|| format!("invalid duration {input:?}: too large"))?;
    }
    Ok(total)
}

/// clap value parser with examples in the error.
pub fn parse_arg(s: &str) -> Result<Duration, String> {
    parse(s).map_err(|e| format!("{e} (examples: 500ms, 5s, 1h30m, 7d)"))
}

/// Compact form for display: `1s`, `250ms`, `1h30m`, `7d`.
pub fn format(d: Duration) -> String {
    let ms = d.as_millis();
    if ms == 0 {
        return "0s".to_owned();
    }
    if !ms.is_multiple_of(1000) {
        return format!("{ms}ms");
    }
    let mut secs = d.as_secs();
    let mut out = String::new();
    for (unit, size) in [("d", 86_400), ("h", 3_600), ("m", 60), ("s", 1)] {
        if secs >= size {
            out.push_str(&format!("{}{unit}", secs / size));
            secs %= size;
        }
    }
    out
}

/// Like [`format`], but rounded to whole seconds once `d` is at least a second.
/// For reports, where `70943ms` would be noise: gives `1m11s`.
pub fn format_rounded(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        return format(d);
    }
    format(Duration::from_secs((d.as_millis() as u64 + 500) / 1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_formatting() {
        assert_eq!(format_rounded(Duration::from_millis(70_943)), "1m11s");
        assert_eq!(format_rounded(Duration::from_millis(10_977)), "11s");
        assert_eq!(format_rounded(Duration::from_millis(250)), "250ms");
    }

    #[test]
    fn parses_single_units() {
        assert_eq!(parse("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse("5s"), Ok(Duration::from_secs(5)));
        assert_eq!(parse("2m"), Ok(Duration::from_secs(120)));
        assert_eq!(parse("1h"), Ok(Duration::from_secs(3_600)));
        assert_eq!(parse("7d"), Ok(Duration::from_secs(604_800)));
        assert_eq!(parse("1w"), Ok(Duration::from_secs(604_800)));
    }

    #[test]
    fn parses_compound_and_whitespace() {
        assert_eq!(parse("1h30m"), Ok(Duration::from_secs(5_400)));
        assert_eq!(parse(" 1m 30s "), Ok(Duration::from_secs(90)));
        assert_eq!(parse("1s500ms"), Ok(Duration::from_millis(1_500)));
    }

    #[test]
    fn rejects_bad_input() {
        for bad in ["", "5", "s", "5x", "1.5s", "-1s", "99999999999999999999s"] {
            assert!(parse(bad).is_err(), "{bad:?} should fail");
        }
        assert!(parse("5").unwrap_err().contains("missing unit"));
    }

    #[test]
    fn formats_round_trip() {
        for s in ["1s", "250ms", "1h30m", "7d", "1d2h3m4s"] {
            assert_eq!(format(parse(s).unwrap()), s);
        }
        assert_eq!(format(Duration::ZERO), "0s");
    }
}
