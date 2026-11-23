//! Small text-drawing helpers: threshold levels, bars and sparklines.

use std::collections::VecDeque;

/// Severity of a value against warn/crit thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Crit,
}

pub fn level(value: f64, warn: f64, crit: f64) -> Level {
    if value >= crit {
        Level::Crit
    } else if value >= warn {
        Level::Warn
    } else {
        Level::Ok
    }
}

/// A horizontal bar of `width` cells: `(filled, empty)` so the caller can style them.
pub fn bar(ratio: f64, width: usize) -> (String, String) {
    let ratio = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = ((ratio * width as f64).round() as usize).min(width);
    ("█".repeat(filled), "░".repeat(width - filled))
}

const TICKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Render the newest `width` values as a sparkline scaled to `lo..=hi`. Newest is on
/// the right; when there are fewer values than `width`, the line is left-padded.
pub fn sparkline(values: &VecDeque<f64>, lo: f64, hi: f64, width: usize) -> String {
    let span = (hi - lo).max(f64::EPSILON);
    let skip = values.len().saturating_sub(width);
    let mut out: String = " ".repeat(width.saturating_sub(values.len()));
    for v in values.iter().skip(skip) {
        let t = ((v - lo) / span).clamp(0.0, 1.0);
        let i = (t * (TICKS.len() - 1) as f64).round() as usize;
        out.push(TICKS[i]);
    }
    out
}

/// Cut `s` to at most `max` characters, ending with `…` when shortened.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// Compact throttle summary for the dashboard: `none`, `idle`, or short reason names
/// such as `power-cap,thermal`.
pub fn throttle_short(reasons: &[String]) -> String {
    let active: Vec<&str> = reasons
        .iter()
        .map(String::as_str)
        .filter(|r| *r != "gpu_idle")
        .map(|r| match r {
            "sw_power_cap" => "power-cap",
            "sw_thermal_slowdown" => "thermal",
            "hw_slowdown" => "hw-slowdown",
            "hw_thermal_slowdown" => "hw-thermal",
            "hw_power_brake_slowdown" => "hw-power-brake",
            "sync_boost" => "sync-boost",
            "applications_clocks_setting" => "app-clocks",
            "display_clock_setting" => "display-clocks",
            other => other,
        })
        .collect();
    match (active.is_empty(), reasons.is_empty()) {
        (false, _) => active.join(","),
        (true, true) => "none".to_owned(),
        (true, false) => "idle".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_short_names() {
        let r = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(throttle_short(&r(&[])), "none");
        assert_eq!(throttle_short(&r(&["gpu_idle"])), "idle");
        assert_eq!(
            throttle_short(&r(&["sw_power_cap", "sw_thermal_slowdown"])),
            "power-cap,thermal"
        );
        assert_eq!(throttle_short(&r(&["new_reason"])), "new_reason");
    }

    #[test]
    fn levels() {
        assert_eq!(level(79.9, 80.0, 95.0), Level::Ok);
        assert_eq!(level(80.0, 80.0, 95.0), Level::Warn);
        assert_eq!(level(95.0, 80.0, 95.0), Level::Crit);
    }

    #[test]
    fn bars() {
        assert_eq!(bar(0.5, 4), ("██".into(), "░░".into()));
        assert_eq!(bar(1.5, 3), ("███".into(), String::new()));
        assert_eq!(bar(f64::NAN, 2), (String::new(), "░░".into()));
    }

    #[test]
    fn sparklines() {
        let v: VecDeque<f64> = [0.0, 50.0, 100.0].into_iter().collect();
        assert_eq!(sparkline(&v, 0.0, 100.0, 5), "  ▁▅█");
        assert_eq!(sparkline(&v, 0.0, 100.0, 2), "▅█");
        assert_eq!(sparkline(&VecDeque::new(), 0.0, 1.0, 3), "   ");
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 4), "abc");
    }
}
