//! `vramble query`: summarize recorded samples over a time window.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde::Serialize;

use crate::Result;
use crate::sampler::GpuFilter;

/// min / avg / p95 / max of one series.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stat {
    pub min: f64,
    pub avg: f64,
    pub p95: f64,
    pub max: f64,
}

impl Stat {
    /// `None` for an empty series. p95 uses the nearest-rank method.
    pub fn of(mut values: Vec<f64>) -> Option<Self> {
        if values.is_empty() {
            return None;
        }
        values.sort_by(f64::total_cmp);
        let n = values.len();
        let rank = ((0.95 * n as f64).ceil() as usize).clamp(1, n);
        Some(Self {
            min: values[0],
            avg: values.iter().sum::<f64>() / n as f64,
            p95: values[rank - 1],
            max: values[n - 1],
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GpuSummary {
    pub gpu: u32,
    pub name: Option<String>,
    pub uuid: Option<String>,
    pub samples: u64,
    pub util_pct: Option<Stat>,
    pub vram_used_bytes: Option<Stat>,
    pub vram_total_bytes: Option<u64>,
    pub temperature_c: Option<Stat>,
    pub power_w: Option<Stat>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcSummary {
    pub pid: u32,
    pub name: String,
    pub gpu: u32,
    /// `None` when the driver never attributed memory to it (WSL2).
    pub peak_mem_bytes: Option<u64>,
    pub samples: u64,
    pub first_seen_ms: i64,
    pub last_seen_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub since_ms: i64,
    pub until_ms: i64,
    /// Timestamps of the first and last sample actually found in the window.
    pub first_sample_ms: Option<i64>,
    pub last_sample_ms: Option<i64>,
    pub gpus: Vec<GpuSummary>,
    pub top_processes: Vec<ProcSummary>,
}

pub const TOP_PROCESSES: usize = 5;

fn ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub fn summarize(
    conn: &Connection,
    since: SystemTime,
    until: SystemTime,
    filter: &GpuFilter,
) -> Result<Summary> {
    let (from, to) = (ms(since), ms(until));

    // Pull the window once and bucket per GPU; p95 needs every value anyway.
    #[derive(Default)]
    struct Series {
        n: u64,
        util: Vec<f64>,
        mem: Vec<f64>,
        temp: Vec<f64>,
        power: Vec<f64>,
    }
    let mut per_gpu: BTreeMap<u32, Series> = BTreeMap::new();
    let (mut first, mut last) = (None::<i64>, None::<i64>);
    let mut stmt = conn.prepare(
        "SELECT ts, gpu, util, mem_used, temp, power FROM samples
         WHERE ts >= ?1 AND ts <= ?2",
    )?;
    let mut rows = stmt.query([from, to])?;
    while let Some(r) = rows.next()? {
        let gpu: u32 = r.get(1)?;
        if !filter.keeps(gpu) {
            continue;
        }
        let ts: i64 = r.get(0)?;
        first = Some(first.map_or(ts, |f: i64| f.min(ts)));
        last = Some(last.map_or(ts, |l: i64| l.max(ts)));
        let s = per_gpu.entry(gpu).or_default();
        s.n += 1;
        if let Some(v) = r.get::<_, Option<f64>>(2)? {
            s.util.push(v);
        }
        if let Some(v) = r.get::<_, Option<i64>>(3)? {
            s.mem.push(v as f64);
        }
        if let Some(v) = r.get::<_, Option<i64>>(4)? {
            s.temp.push(v as f64);
        }
        if let Some(v) = r.get::<_, Option<f64>>(5)? {
            s.power.push(v);
        }
    }

    let mut names: BTreeMap<u32, (String, String, i64)> = BTreeMap::new();
    let mut stmt = conn.prepare("SELECT gpu, uuid, name, mem_total FROM gpus")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        names.insert(r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?));
    }

    let gpus = per_gpu
        .into_iter()
        .map(|(gpu, s)| {
            let meta = names.get(&gpu);
            GpuSummary {
                gpu,
                name: meta.map(|m| m.1.clone()),
                uuid: meta.map(|m| m.0.clone()),
                samples: s.n,
                util_pct: Stat::of(s.util),
                vram_used_bytes: Stat::of(s.mem),
                vram_total_bytes: meta.and_then(|m| u64::try_from(m.2).ok()),
                temperature_c: Stat::of(s.temp),
                power_w: Stat::of(s.power),
            }
        })
        .collect();

    // Top processes by peak memory; processes with no memory data sort last.
    let mut stmt = conn.prepare(
        "SELECT pid, name, gpu, MAX(mem_used) AS peak, COUNT(*), MIN(ts), MAX(ts)
         FROM proc_samples
         WHERE ts >= ?1 AND ts <= ?2
         GROUP BY pid, name, gpu
         ORDER BY peak IS NULL, peak DESC, COUNT(*) DESC, pid",
    )?;
    let mut rows = stmt.query([from, to])?;
    let mut top_processes = Vec::new();
    while let Some(r) = rows.next()? {
        let gpu: u32 = r.get(2)?;
        if !filter.keeps(gpu) {
            continue;
        }
        top_processes.push(ProcSummary {
            pid: r.get(0)?,
            name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            gpu,
            peak_mem_bytes: r
                .get::<_, Option<i64>>(3)?
                .and_then(|v| u64::try_from(v).ok()),
            samples: r.get::<_, i64>(4)?.try_into().unwrap_or(0),
            first_seen_ms: r.get(5)?,
            last_seen_ms: r.get(6)?,
        });
        if top_processes.len() == TOP_PROCESSES {
            break;
        }
    }

    Ok(Summary {
        since_ms: from,
        until_ms: to,
        first_sample_ms: first,
        last_sample_ms: last,
        gpus,
        top_processes,
    })
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Human-readable report.
pub fn render_table(s: &Summary, window: &str) -> String {
    let mut out = String::new();
    if s.gpus.is_empty() {
        out.push_str(&format!("No samples in the last {window}.\n"));
        return out;
    }
    let span = match (s.first_sample_ms, s.last_sample_ms) {
        (Some(a), Some(b)) => crate::duration::format_rounded(std::time::Duration::from_millis(
            u64::try_from((b - a).max(0)).unwrap_or(0),
        )),
        _ => "0s".into(),
    };
    out.push_str(&format!("Last {window} ({span} of data)\n"));

    for g in &s.gpus {
        out.push_str(&format!(
            "\nGPU {}  {}  ({} samples)\n",
            g.gpu,
            g.name.as_deref().unwrap_or("?"),
            g.samples
        ));
        let mut rows = vec![["", "MIN", "AVG", "P95", "MAX"].map(String::from).to_vec()];
        let mut add = |label: &str, stat: Option<Stat>, f: &dyn Fn(f64) -> String| {
            let cells = match stat {
                Some(st) => vec![f(st.min), f(st.avg), f(st.p95), f(st.max)],
                None => vec!["-".into(); 4],
            };
            let mut row = vec![label.to_owned()];
            row.extend(cells);
            rows.push(row);
        };
        add("util", g.util_pct, &|v| format!("{v:.0}%"));
        add("vram", g.vram_used_bytes, &|v| {
            format!("{:.1} GiB", v / GIB)
        });
        add("temp", g.temperature_c, &|v| format!("{v:.0}°C"));
        add("power", g.power_w, &|v| format!("{v:.0} W"));
        out.push_str(&align_right(&rows));
    }

    out.push_str(&format!("\nTop {TOP_PROCESSES} processes by peak memory\n"));
    if s.top_processes.is_empty() {
        out.push_str("  none recorded\n");
    } else {
        let mut rows = vec![
            ["PID", "GPU", "PEAK", "SEEN", "NAME"]
                .map(String::from)
                .to_vec(),
        ];
        for p in &s.top_processes {
            rows.push(vec![
                p.pid.to_string(),
                p.gpu.to_string(),
                p.peak_mem_bytes
                    .map_or_else(|| "-".into(), crate::render::human_bytes),
                crate::duration::format_rounded(std::time::Duration::from_millis(
                    u64::try_from((p.last_seen_ms - p.first_seen_ms).max(0)).unwrap_or(0),
                )),
                p.name.clone(),
            ]);
        }
        out.push_str(&align_left(&rows));
    }
    out
}

fn widths(rows: &[Vec<String>]) -> Vec<usize> {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    (0..cols)
        .map(|c| {
            rows.iter()
                .filter_map(|r| r.get(c))
                .map(|s| s.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect()
}

/// First column left-aligned, the rest right-aligned (numbers).
fn align_right(rows: &[Vec<String>]) -> String {
    let w = widths(rows);
    let mut out = String::new();
    for row in rows {
        let mut line = String::from("  ");
        for (c, cell) in row.iter().enumerate() {
            let pad = w[c].saturating_sub(cell.chars().count());
            if c == 0 {
                line.push_str(cell);
                line.extend(std::iter::repeat_n(' ', pad));
            } else {
                line.push_str("  ");
                line.extend(std::iter::repeat_n(' ', pad));
                line.push_str(cell);
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn align_left(rows: &[Vec<String>]) -> String {
    let w = widths(rows);
    let mut out = String::new();
    for row in rows {
        let mut line = String::from("  ");
        for (c, cell) in row.iter().enumerate() {
            if c > 0 {
                line.push_str("  ");
            }
            line.push_str(cell);
            line.extend(std::iter::repeat_n(
                ' ',
                w[c].saturating_sub(cell.chars().count()),
            ));
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::backend::mock::Fixture;
    use crate::model::Snapshot;
    use crate::sinks::recorder::Recorder;

    #[test]
    fn stats_nearest_rank_p95() {
        let s = Stat::of((1..=100).map(f64::from).collect()).unwrap();
        assert_eq!((s.min, s.avg, s.p95, s.max), (1.0, 50.5, 95.0, 100.0));
        let s = Stat::of(vec![7.0]).unwrap();
        assert_eq!((s.min, s.p95, s.max), (7.0, 7.0, 7.0));
        let s = Stat::of(vec![10.0, 0.0, 20.0]).unwrap();
        assert_eq!((s.min, s.avg, s.p95, s.max), (0.0, 10.0, 20.0, 20.0));
        assert!(Stat::of(vec![]).is_none());
    }

    /// Record the 4 fixture frames 5 s apart, starting at t=1000 s.
    fn recorded() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.db");
        let fx = Fixture::builtin();
        let mut rec = Recorder::open(&path).unwrap();
        rec.upsert_devices(&fx.devices).unwrap();
        for (i, frame) in fx.frames.iter().enumerate() {
            rec.insert(&Snapshot {
                ts: UNIX_EPOCH + Duration::from_secs(1_000 + 5 * i as u64),
                gpus: frame.clone(),
            })
            .unwrap();
        }
        drop(rec);
        let conn = crate::sinks::recorder::open_read_only(&path).unwrap();
        (dir, conn)
    }

    fn t(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn aggregates_fixture() {
        let (_dir, conn) = recorded();
        let s = summarize(&conn, t(900), t(2_000), &GpuFilter::all()).unwrap();
        assert_eq!(s.gpus.len(), 2);
        let g1 = &s.gpus[1];
        assert_eq!(g1.samples, 4);
        // GPU 1 util over frames: 97, 99, 98, 0
        let u = g1.util_pct.unwrap();
        assert_eq!((u.min, u.avg, u.p95, u.max), (0.0, 73.5, 99.0, 99.0));
        let temp = g1.temperature_c.unwrap();
        assert_eq!((temp.min, temp.max), (63.0, 86.0));
        assert_eq!(g1.name.as_deref(), Some("NVIDIA A2"));
        // Top processes: python (vllm) peak 18.2G first, then train.py, then Xorg.
        let pids: Vec<u32> = s.top_processes.iter().map(|p| p.pid).collect();
        assert_eq!(pids, vec![41233, 52110, 3021]);
        assert_eq!(s.top_processes[0].samples, 2);
        insta::assert_snapshot!(render_table(&s, "1h"));
        insta::assert_json_snapshot!(s);
    }

    #[test]
    fn window_and_gpu_filter() {
        let (_dir, conn) = recorded();
        // Only the last two frames (t=1010, 1015).
        let s = summarize(&conn, t(1_010), t(2_000), &GpuFilter::only(vec![0])).unwrap();
        assert_eq!(s.gpus.len(), 1);
        assert_eq!(s.gpus[0].samples, 2);
        assert_eq!(s.gpus[0].util_pct.unwrap().max, 12.0);
        let pids: Vec<u32> = s.top_processes.iter().map(|p| p.pid).collect();
        assert_eq!(
            pids,
            vec![3021],
            "vllm exited before t=1010; train.py is on GPU 1"
        );
    }

    #[test]
    fn empty_window() {
        let (_dir, conn) = recorded();
        let s = summarize(&conn, t(5_000), t(6_000), &GpuFilter::all()).unwrap();
        assert!(s.gpus.is_empty());
        assert_eq!(render_table(&s, "1h"), "No samples in the last 1h.\n");
    }

    #[test]
    fn processes_without_memory_sort_last() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.db");
        let mut rec = Recorder::open(&path).unwrap();
        let mut gpus = Fixture::builtin().frames[0].clone();
        gpus[0].processes[0].used_mem_bytes = None; // python: no memory data
        rec.insert(&Snapshot { ts: t(1_000), gpus }).unwrap();
        drop(rec);
        let conn = crate::sinks::recorder::open_read_only(&path).unwrap();
        let s = summarize(&conn, t(0), t(2_000), &GpuFilter::all()).unwrap();
        let last = s.top_processes.last().unwrap();
        assert_eq!((last.pid, last.peak_mem_bytes), (41233, None));
    }
}
