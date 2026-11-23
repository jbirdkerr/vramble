//! Plain-text and JSON rendering of a snapshot, used by `vramble snapshot`.

use serde::Serialize;

use crate::model::{DeviceInfo, GpuSample, Snapshot};

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

#[derive(Debug, Clone, Copy, Default)]
pub struct RenderOptions {
    pub processes: bool,
}

/// JSON document for `snapshot --json`: the sample fields plus each GPU's name and
/// the driver/CUDA versions.
#[derive(Debug, Serialize)]
pub struct SnapshotDoc<'a> {
    pub timestamp_ms: u64,
    pub driver_version: Option<&'a str>,
    pub cuda_version: Option<&'a str>,
    pub gpus: Vec<GpuDoc<'a>>,
}

#[derive(Debug, Serialize)]
pub struct GpuDoc<'a> {
    pub name: &'a str,
    #[serde(flatten)]
    pub sample: &'a GpuSample,
}

pub fn json(snap: &Snapshot, devices: &[DeviceInfo]) -> serde_json::Result<String> {
    let first = devices.first();
    let doc = SnapshotDoc {
        timestamp_ms: snap
            .ts
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0),
        driver_version: first.map(|d| d.driver_version.as_str()),
        cuda_version: first.and_then(|d| d.cuda_version.as_deref()),
        gpus: snap
            .gpus
            .iter()
            .map(|g| GpuDoc {
                name: name_of(devices, g.index),
                sample: g,
            })
            .collect(),
    };
    serde_json::to_string_pretty(&doc)
}

pub fn table(snap: &Snapshot, devices: &[DeviceInfo], opts: RenderOptions) -> String {
    let mut out = String::new();
    if let Some(d) = devices.first() {
        out.push_str(&format!(
            "driver {}  CUDA {}\n\n",
            d.driver_version,
            d.cuda_version.as_deref().unwrap_or("-")
        ));
    }

    let mut rows = vec![
        [
            "GPU", "NAME", "UTIL", "VRAM", "TEMP", "POWER", "FAN", "SM", "PSTATE", "THROTTLE",
        ]
        .map(String::from)
        .to_vec(),
    ];
    for g in &snap.gpus {
        rows.push(vec![
            g.index.to_string(),
            name_of(devices, g.index).to_owned(),
            opt(g.util_gpu_pct, |v| format!("{v}%")),
            format!(
                "{:.1} / {:.1} GiB",
                g.mem_used_bytes as f64 / GIB,
                g.mem_total_bytes as f64 / GIB
            ),
            opt(g.temperature_c, |v| format!("{v}°C")),
            match (g.power_w, g.power_limit_w) {
                (Some(p), Some(l)) => format!("{p:.0} / {l:.0} W"),
                (Some(p), None) => format!("{p:.0} W"),
                _ => "-".to_owned(),
            },
            opt(g.fan_pct, |v| format!("{v}%")),
            opt(g.clock_sm_mhz, |v| format!("{v} MHz")),
            opt(g.pstate, |v| format!("P{v}")),
            throttle_label(&g.throttle_reasons),
        ]);
    }
    out.push_str(&align(&rows));

    if opts.processes {
        out.push('\n');
        let mut procs: Vec<_> = snap
            .gpus
            .iter()
            .flat_map(|g| g.processes.iter().map(move |p| (g.index, p)))
            .collect();
        if procs.is_empty() {
            out.push_str("No GPU processes reported.\n");
        } else {
            procs.sort_by(|a, b| {
                b.1.used_mem_bytes
                    .cmp(&a.1.used_mem_bytes)
                    .then(a.1.pid.cmp(&b.1.pid))
            });
            let mut rows = vec![
                ["PID", "GPU", "MEM", "TYPE", "NAME"]
                    .map(String::from)
                    .to_vec(),
            ];
            for (gpu, p) in procs {
                rows.push(vec![
                    p.pid.to_string(),
                    gpu.to_string(),
                    opt(p.used_mem_bytes, human_bytes),
                    p.kind.short().to_owned(),
                    p.name.clone(),
                ]);
            }
            out.push_str(&align(&rows));
        }
    }
    out
}

/// `none` when the GPU is unthrottled or merely idle; otherwise the reasons.
pub fn throttle_label(reasons: &[String]) -> String {
    let active: Vec<&str> = reasons
        .iter()
        .map(String::as_str)
        .filter(|r| *r != "gpu_idle")
        .collect();
    if active.is_empty() {
        if reasons.is_empty() { "none" } else { "idle" }.to_owned()
    } else {
        active.join(",")
    }
}

/// Compact size for process tables: `612M`, `18.2G`.
pub fn human_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= GIB {
        format!("{:.1}G", b / GIB)
    } else {
        format!("{:.0}M", b / MIB)
    }
}

fn name_of(devices: &[DeviceInfo], index: u32) -> &str {
    devices
        .iter()
        .find(|d| d.index == index)
        .map_or("?", |d| d.name.as_str())
}

fn opt<T>(v: Option<T>, f: impl FnOnce(T) -> String) -> String {
    v.map_or_else(|| "-".to_owned(), f)
}

/// Left-align columns separated by two spaces, with no trailing whitespace.
fn align(rows: &[Vec<String>]) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..cols)
        .map(|c| {
            rows.iter()
                .filter_map(|r| r.get(c))
                .map(|s| s.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = String::new();
    for row in rows {
        let mut line = String::new();
        for (c, cell) in row.iter().enumerate() {
            if c > 0 {
                line.push_str("  ");
            }
            line.push_str(cell);
            let pad = widths[c].saturating_sub(cell.chars().count());
            line.extend(std::iter::repeat_n(' ', pad));
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_labels() {
        assert_eq!(throttle_label(&[]), "none");
        assert_eq!(throttle_label(&["gpu_idle".into()]), "idle");
        assert_eq!(
            throttle_label(&["gpu_idle".into(), "sw_power_cap".into()]),
            "sw_power_cap"
        );
    }

    #[test]
    fn human_bytes_units() {
        assert_eq!(human_bytes(612 * 1024 * 1024), "612M");
        assert_eq!(human_bytes(18_636 * 1024 * 1024), "18.2G");
    }
}
