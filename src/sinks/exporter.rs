//! Prometheus exporter: `/metrics` and `/healthz`.
//!
//! Each scrape renders the most recent snapshot (text format 0.0.4). Nothing is
//! cached between scrapes, so series for exited processes vanish on the next sample
//! and cardinality is bounded by what is running right now. A scrape never calls
//! NVML: the sampler owns the backend.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tokio::net::TcpListener;
use tokio::sync::broadcast;

use crate::model::{DeviceInfo, GpuSample, Snapshot};
use crate::sampler::{Sampler, SamplerStats};

pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Throttle reasons always exported (as 0 or 1) so series don't flap in and out.
pub const KNOWN_THROTTLE_REASONS: [&str; 9] = [
    "gpu_idle",
    "applications_clocks_setting",
    "sw_power_cap",
    "hw_slowdown",
    "sync_boost",
    "sw_thermal_slowdown",
    "hw_thermal_slowdown",
    "hw_power_brake_slowdown",
    "display_clock_setting",
];

/// Shared state read by HTTP handlers.
#[derive(Clone)]
pub struct Exporter {
    devices: Arc<Vec<DeviceInfo>>,
    latest: Arc<RwLock<Option<Arc<Snapshot>>>>,
    stats: Arc<SamplerStats>,
    interval: Duration,
}

impl Exporter {
    pub fn new(devices: Vec<DeviceInfo>, stats: Arc<SamplerStats>, interval: Duration) -> Self {
        Self {
            devices: Arc::new(devices),
            latest: Arc::new(RwLock::new(None)),
            stats,
            interval,
        }
    }

    /// Keep `latest` up to date from the sampler's broadcast.
    pub fn follow(
        &self,
        mut rx: broadcast::Receiver<Arc<Snapshot>>,
    ) -> tokio::task::JoinHandle<()> {
        let latest = self.latest.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(s) => *latest.write().unwrap_or_else(|p| p.into_inner()) = Some(s),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    pub fn router(self) -> Router {
        Router::new()
            .route("/metrics", get(metrics_handler))
            .route("/healthz", get(healthz_handler))
            .route("/", get(index_handler))
            .with_state(self)
    }

    fn latest(&self) -> Option<Arc<Snapshot>> {
        self.latest
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

async fn metrics_handler(State(ex): State<Exporter>) -> Response {
    let body = render(ex.latest().as_deref(), &ex.devices, ex.stats.errors());
    ([(header::CONTENT_TYPE, CONTENT_TYPE)], body).into_response()
}

async fn healthz_handler(State(ex): State<Exporter>) -> Response {
    if is_healthy(ex.stats.last_success(), SystemTime::now(), ex.interval) {
        (StatusCode::OK, "ok\n").into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "stale: no successful sample recently\n",
        )
            .into_response()
    }
}

async fn index_handler() -> &'static str {
    "vramble exporter: see /metrics and /healthz\n"
}

/// Healthy when the last successful sample is younger than 3 intervals.
pub fn is_healthy(last_success: Option<SystemTime>, now: SystemTime, interval: Duration) -> bool {
    last_success.is_some_and(|t| now.duration_since(t).unwrap_or_default() < interval * 3)
}

/// Bind, then serve until `shutdown` resolves. Returns the bound address via
/// `on_bound` before serving, so callers can print it (useful with port 0).
pub async fn serve(
    listen: SocketAddr,
    exporter: Exporter,
    sampler: &Sampler,
    on_bound: impl FnOnce(SocketAddr),
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|e| std::io::Error::new(e.kind(), format!("cannot listen on {listen}: {e}")))?;
    on_bound(listener.local_addr()?);
    let _follow = exporter.follow(sampler.subscribe());
    axum::serve(listener, exporter.router())
        .with_graceful_shutdown(shutdown)
        .await
}

// ---------------------------------------------------------------------------
// Text format rendering

struct Family<'a> {
    out: &'a mut String,
}

impl Family<'_> {
    fn begin<'o>(out: &'o mut String, name: &str, kind: &str, help: &str) -> Family<'o> {
        let _ = writeln!(out, "# HELP {name} {help}");
        let _ = writeln!(out, "# TYPE {name} {kind}");
        Family { out }
    }

    fn sample(&mut self, name: &str, labels: &[(&str, &str)], value: f64) {
        self.out.push_str(name);
        if !labels.is_empty() {
            self.out.push('{');
            for (i, (k, v)) in labels.iter().enumerate() {
                if i > 0 {
                    self.out.push(',');
                }
                let _ = write!(self.out, "{k}=\"{}\"", escape(v));
            }
            self.out.push('}');
        }
        let _ = writeln!(self.out, " {}", fmt_value(value));
    }
}

fn escape(v: &str) -> String {
    let mut s = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '\\' => s.push_str("\\\\"),
            '"' => s.push_str("\\\""),
            '\n' => s.push_str("\\n"),
            c => s.push(c),
        }
    }
    s
}

fn fmt_value(v: f64) -> String {
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        if v > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        }
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// Render all metric families. Families with no samples are omitted entirely.
pub fn render(snap: Option<&Snapshot>, devices: &[DeviceInfo], scrape_errors: u64) -> String {
    let gpus: &[GpuSample] = snap.map_or(&[], |s| s.gpus.as_slice());
    let mut out = String::with_capacity(4096);

    // Base GPU labels: gpu, uuid, name.
    let base: Vec<(String, &GpuSample, &str)> = gpus
        .iter()
        .map(|g| {
            let name = devices
                .iter()
                .find(|d| d.index == g.index)
                .map_or("", |d| d.name.as_str());
            (g.index.to_string(), g, name)
        })
        .collect();
    let labels = |idx: &str, g: &GpuSample, name: &str| -> Vec<(&'static str, String)> {
        vec![
            ("gpu", idx.to_owned()),
            ("uuid", g.uuid.clone()),
            ("name", name.to_owned()),
        ]
    };

    // Helper for one-value-per-GPU gauges with optional values.
    let gauge =
        |out: &mut String, metric: &str, help: &str, value: &dyn Fn(&GpuSample) -> Option<f64>| {
            let values: Vec<_> = base
                .iter()
                .filter_map(|(i, g, n)| value(g).map(|v| (i, *g, *n, v)))
                .collect();
            if values.is_empty() {
                return;
            }
            let mut fam = Family::begin(out, metric, "gauge", help);
            for (i, g, n, v) in values {
                let l = labels(i, g, n);
                let l: Vec<(&str, &str)> = l.iter().map(|(k, v)| (*k, v.as_str())).collect();
                fam.sample(metric, &l, v);
            }
        };

    gauge(
        &mut out,
        "vramble_gpu_utilization_ratio",
        "Share of time one or more kernels was running (0-1).",
        &|g| g.util_gpu_pct.map(|v| f64::from(v) / 100.0),
    );
    gauge(
        &mut out,
        "vramble_memory_utilization_ratio",
        "Share of time device memory was being read or written (0-1). Not occupancy.",
        &|g| g.util_mem_pct.map(|v| f64::from(v) / 100.0),
    );
    gauge(
        &mut out,
        "vramble_memory_used_bytes",
        "Device memory in use.",
        &|g| Some(g.mem_used_bytes as f64),
    );
    gauge(
        &mut out,
        "vramble_memory_total_bytes",
        "Total device memory.",
        &|g| Some(g.mem_total_bytes as f64),
    );
    gauge(
        &mut out,
        "vramble_temperature_celsius",
        "GPU core temperature.",
        &|g| g.temperature_c.map(f64::from),
    );
    gauge(
        &mut out,
        "vramble_power_watts",
        "Current power draw.",
        &|g| g.power_w,
    );
    gauge(
        &mut out,
        "vramble_power_limit_watts",
        "Enforced power limit.",
        &|g| g.power_limit_w,
    );
    gauge(
        &mut out,
        "vramble_fan_speed_ratio",
        "Fan speed as a share of maximum (0-1), averaged across fans.",
        &|g| g.fan_pct.map(|v| f64::from(v) / 100.0),
    );
    gauge(
        &mut out,
        "vramble_performance_state",
        "Current performance state (0 = P0, maximum performance).",
        &|g| g.pstate.map(f64::from),
    );

    // Clocks, with a `clock` label.
    let clocks: Vec<_> = base
        .iter()
        .flat_map(|(i, g, n)| {
            [("sm", g.clock_sm_mhz), ("mem", g.clock_mem_mhz)]
                .into_iter()
                .filter_map(move |(c, v)| v.map(|v| (i, *g, *n, c, f64::from(v) * 1e6)))
        })
        .collect();
    if !clocks.is_empty() {
        let name = "vramble_clock_hertz";
        let mut fam = Family::begin(&mut out, name, "gauge", "Current clock frequency.");
        for (i, g, n, clock, hz) in clocks {
            let l = labels(i, g, n);
            let mut l: Vec<(&str, &str)> = l.iter().map(|(k, v)| (*k, v.as_str())).collect();
            l.push(("clock", clock));
            fam.sample(name, &l, hz);
        }
    }

    // Throttle reasons: every known reason as 0/1, plus any unknown active ones.
    if !base.is_empty() {
        let name = "vramble_throttle_active";
        let mut fam = Family::begin(
            &mut out,
            name,
            "gauge",
            "1 if the clock throttle reason is active.",
        );
        for (i, g, n) in &base {
            let extra = g
                .throttle_reasons
                .iter()
                .map(String::as_str)
                .filter(|r| !KNOWN_THROTTLE_REASONS.contains(r));
            for reason in KNOWN_THROTTLE_REASONS.into_iter().chain(extra) {
                let active = g.throttle_reasons.iter().any(|r| r == reason);
                let l = labels(i, g, n);
                let mut l: Vec<(&str, &str)> = l.iter().map(|(k, v)| (*k, v.as_str())).collect();
                l.push(("reason", reason));
                fam.sample(name, &l, if active { 1.0 } else { 0.0 });
            }
        }
    }

    // ECC (counter), with a `type` label.
    let ecc: Vec<_> = base
        .iter()
        .filter_map(|(i, g, n)| g.ecc_errors.map(|e| (i, *g, *n, e)))
        .collect();
    if !ecc.is_empty() {
        let name = "vramble_ecc_errors_total";
        let mut fam = Family::begin(
            &mut out,
            name,
            "counter",
            "Lifetime ECC memory errors reported by the driver.",
        );
        for (i, g, n, e) in ecc {
            for (kind, v) in [("corrected", e.corrected), ("uncorrected", e.uncorrected)] {
                let l = labels(i, g, n);
                let mut l: Vec<(&str, &str)> = l.iter().map(|(k, v)| (*k, v.as_str())).collect();
                l.push(("type", kind));
                fam.sample(name, &l, v as f64);
            }
        }
    }

    // Per-process memory (only processes the driver attributes memory to).
    let procs: Vec<_> = base
        .iter()
        .flat_map(|(i, g, n)| {
            g.processes
                .iter()
                .filter_map(move |p| p.used_mem_bytes.map(|m| (i, *g, *n, p, m)))
        })
        .collect();
    if !procs.is_empty() {
        let name = "vramble_process_memory_used_bytes";
        let mut fam = Family::begin(&mut out, name, "gauge", "Device memory used by a process.");
        for (i, g, n, p, mem) in procs {
            let pid = p.pid.to_string();
            let l = labels(i, g, n);
            let mut l: Vec<(&str, &str)> = l.iter().map(|(k, v)| (*k, v.as_str())).collect();
            l.push(("pid", &pid));
            l.push(("process", &p.name));
            fam.sample(name, &l, mem as f64);
        }
    }

    // Info: one series per GPU with driver and CUDA versions.
    if !base.is_empty() {
        let name = "vramble_info";
        let mut fam = Family::begin(
            &mut out,
            name,
            "gauge",
            "Static GPU and driver information (always 1).",
        );
        for (i, g, n) in &base {
            let dev = devices.iter().find(|d| d.index == g.index);
            let driver = dev.map_or("", |d| d.driver_version.as_str());
            let cuda = dev.and_then(|d| d.cuda_version.as_deref()).unwrap_or("");
            let l = labels(i, g, n);
            let mut l: Vec<(&str, &str)> = l.iter().map(|(k, v)| (*k, v.as_str())).collect();
            l.push(("driver_version", driver));
            l.push(("cuda_version", cuda));
            fam.sample(name, &l, 1.0);
        }
    }

    // Exporter health.
    if let Some(s) = snap {
        let ts =
            s.ts.duration_since(UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64());
        let name = "vramble_last_sample_timestamp_seconds";
        Family::begin(
            &mut out,
            name,
            "gauge",
            "Unix time of the sample being served.",
        )
        .sample(name, &[], ts);
    }
    let name = "vramble_scrape_errors_total";
    Family::begin(
        &mut out,
        name,
        "counter",
        "Failed attempts to sample the GPUs since start.",
    )
    .sample(name, &[], scrape_errors as f64);

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mock::Fixture;

    fn snap(frame: usize) -> Snapshot {
        Snapshot {
            ts: UNIX_EPOCH + Duration::from_millis(1_795_356_131_000),
            gpus: Fixture::builtin().frames[frame].clone(),
        }
    }

    #[test]
    fn renders_fixture() {
        let fx = Fixture::builtin();
        insta::assert_snapshot!(render(Some(&snap(0)), &fx.devices, 2));
    }

    #[test]
    fn no_snapshot_yet_still_valid() {
        insta::assert_snapshot!(render(None, &[], 0));
    }

    #[test]
    fn exited_processes_drop_out() {
        let fx = Fixture::builtin();
        let before = render(Some(&snap(1)), &fx.devices, 0);
        let after = render(Some(&snap(2)), &fx.devices, 0);
        assert!(before.contains("pid=\"41233\""));
        assert!(
            !after.contains("pid=\"41233\""),
            "vllm exited; its series must go"
        );
        assert!(after.contains("pid=\"3021\""));
    }

    #[test]
    fn optional_fields_are_skipped_not_zeroed() {
        let fx = Fixture::builtin();
        let out = render(Some(&snap(0)), &fx.devices, 0);
        // GPU 1 has no fan; GPU 0 has no ECC.
        assert!(out.contains("vramble_fan_speed_ratio{gpu=\"0\""));
        assert!(!out.contains("vramble_fan_speed_ratio{gpu=\"1\""));
        assert!(!out.contains("vramble_ecc_errors_total{gpu=\"0\""));
        assert!(out.contains("vramble_ecc_errors_total{gpu=\"1\""));
    }

    #[test]
    fn process_without_memory_is_not_exported() {
        let fx = Fixture::builtin();
        let mut s = snap(0);
        for p in &mut s.gpus[0].processes {
            p.used_mem_bytes = None;
        }
        let out = render(Some(&s), &fx.devices, 0);
        assert!(!out.contains("pid=\"41233\""));
        assert!(out.contains("pid=\"52110\""));
    }

    #[test]
    fn label_values_are_escaped() {
        assert_eq!(escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(escape("x\ny"), "x\\ny");
    }

    #[test]
    fn values_format() {
        assert_eq!(fmt_value(1.0), "1");
        assert_eq!(fmt_value(0.71), "0.71");
        assert_eq!(fmt_value(1.86e9), "1860000000");
        assert_eq!(fmt_value(f64::NAN), "NaN");
    }

    #[test]
    fn health_window() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let i = Duration::from_secs(5);
        assert!(!is_healthy(None, now, i));
        assert!(is_healthy(Some(now - Duration::from_secs(14)), now, i));
        assert!(!is_healthy(Some(now - Duration::from_secs(15)), now, i));
    }

    /// Runs only where `promtool` is installed (CI installs it).
    #[test]
    fn promtool_accepts_output() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let Ok(mut child) = Command::new("promtool")
            .args(["check", "metrics"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        else {
            eprintln!("promtool not found; skipping");
            return;
        };
        let fx = Fixture::builtin();
        let body = render(Some(&snap(0)), &fx.devices, 0);
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(),
            "promtool: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
