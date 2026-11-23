# vramble — Build Spec

Nov 22, 2026 · @Justin Kerr

## Overview and goals

`vramble` is a single-binary Rust CLI that reads NVIDIA GPU telemetry through NVML. It can show that telemetry as a live terminal dashboard, serve it as Prometheus metrics, or record it to SQLite. It is the observability layer for a desktop workstation running inference or batch jobs, natively on Linux or under WSL2.

**Who it's for:** one operator (the author) running one to a few NVIDIA GPUs on Linux, who wants something nicer than `watch nvidia-smi` and lighter than DCGM plus a full Grafana stack.

**Success criteria**

- `vramble` with no arguments opens a TUI in under 1 second and updates once per second.
- `vramble serve` exposes `/metrics` that Prometheus can scrape. It must keep running for days without memory growth.
- `vramble record` writes samples to SQLite, and `vramble query` can summarize a time window.
- The project builds and passes all tests on a machine with **no GPU**, by using a mock backend.
- The code is clean enough to serve as a portfolio piece and a write-up subject.

**Non-goals (for now)**

- AMD (ROCm) or Intel GPUs. The backend trait should leave room for them, but none are implemented.
- Multi-node aggregation. That belongs to Prometheus.
- Changing GPU settings, such as power limits or clocks. `vramble` is read-only.
- Native Windows and macOS. Running inside WSL2 is supported.
- Kubernetes integration (pod attribution, DaemonSet, container image).

## Scope and milestones

Build in four milestones, and keep the project working and tagged at the end of each one. M1 and M2 make up the MVP. M3 and M4 are worth having but not required.

| Milestone | Delivers | Done when |
| --- | --- | --- |
| M1: Core and `snapshot` | Backend trait, NVML and mock backends, data model, `vramble snapshot` (table and `--json`) | `snapshot` prints correct data on a real GPU and passes tests against the mock |
| M2: TUI | `vramble` / `vramble tui` live dashboard with per-GPU panels, sparklines and a process table | Runs for 10 or more minutes with no flicker or panics, and quits cleanly with `q` or Ctrl-C |
| M3: Exporter | `vramble serve` with a Prometheus `/metrics` endpoint, `/healthz`, and a systemd unit | `curl /metrics` passes `promtool check metrics`, and the systemd unit starts and serves cleanly |
| M4: Record and alerts | `vramble record` to SQLite with retention, `vramble query`, and threshold alerts sent to stderr, a command hook, or a webhook | 24 hours of recording stays under \~50 MB at a 5 s interval, and alerts fire and clear with hysteresis |

## CLI interface

The interface uses `clap` (derive) with subcommands. Running with no subcommand is the same as `tui`.

| Command | Purpose | Key flags |
| --- | --- | --- |
| `vramble` / `vramble tui` | Live dashboard | `--interval <dur>` (default `1s`), `--gpu <idx,...>` |
| `vramble snapshot` | Read once and print | `--json`, `--gpu`, `--no-procs` |
| `vramble serve` | Prometheus exporter | `--listen` (default `0.0.0.0:9393`), `--interval` (default `5s`) |
| `vramble record` | Sample to SQLite | `--db <path>`, `--interval` (default `5s`), `--retention <dur>` (default `7d`) |
| `vramble query` | Summarize recorded data | `--db`, `--since <dur>`, `--gpu`, `--json` |
| `vramble check` | Diagnose the NVML setup | none; it exits non-zero with a hint on failure |

**Global flags:** `--config <path>`, `--backend nvml|mock` (hidden flag, defaults to `nvml`), `-v` / `-q`, and `--color auto|always|never`.

**Config file:** this is optional TOML at `$XDG_CONFIG_HOME/vramble/config.toml`. Precedence is CLI flags, then environment variables (`VRAMBLE_*`), then the config file, then defaults. Example:

```toml
interval = "1s"

[serve]
listen = "0.0.0.0:9393"

[record]
db = "~/.local/share/vramble/vramble.db"
retention = "7d"

[[alerts]]
name = "hot"
metric = "temperature_c"
op = ">"
threshold = 83
for = "30s"
action = { command = "notify-send 'GPU {gpu} hot: {value}C'" }
```

**Exit codes:** `0` means OK, `1` is a runtime error, `2` is a usage error, and `3` means NVML is unavailable (no driver, library, or permission).

## Architecture and crates

All GPU access goes through one `Backend` trait. One sampler task polls it and broadcasts an immutable `Snapshot` to whichever sinks the subcommand turns on. That keeps NVML calls in one place and lets every sink run against the mock.

&#91;embedded content: gpuwatch data flow · 2 backends, 1 sampler, 4 sinks\]

`serve` runs the exporter, and the alert engine too when alerts are configured. `record` runs the recorder and alerts. `tui` runs the TUI and alerts (shown in the status bar). Sinks never call the backend directly.

**Crates** (use the current stable version of each and pin it in `Cargo.lock`):

| Need | Crate | Notes |
| --- | --- | --- |
| NVML bindings | `nvml-wrapper` | Loads `libnvidia-ml.so` at runtime, so there is no build-time CUDA dependency |
| CLI | `clap` (derive, env) |  |
| TUI | `ratatui` + `crossterm` |  |
| Async runtime | `tokio` (rt-multi-thread, macros, signal, sync, time) |  |
| HTTP | `axum` | `/metrics` and `/healthz` only |
| Metrics | `prometheus-client` | Hand-rolling text format 0.0.4 is acceptable too |
| Storage | `rusqlite` (bundled) | WAL mode |
| Config | `serde` + `toml` + `humantime-serde` |  |
| Errors | `thiserror` (lib) + `anyhow` (bin) |  |
| Logging | `tracing` + `tracing-subscriber` | Logs go to stderr and must never write into the TUI |
| Tests | `insta`, `assert_cmd`, `predicates` |  |

**Module layout**

```
src/
  main.rs          # clap parse, dispatch
  cli.rs           # arg structs
  config.rs        # TOML + env + flag merge
  model.rs         # Snapshot, GpuSample, ProcSample
  backend/
    mod.rs         # trait Backend
    nvml.rs
    mock.rs        # scripted + random-walk modes
  sampler.rs       # interval loop -> tokio::sync::broadcast
  sinks/
    tui/ (app.rs, ui.rs, widgets.rs)
    exporter.rs
    recorder.rs
    alerts.rs
  procs.rs         # pid -> name/cmdline via /proc
```

**Data model**

```rust
pub trait Backend: Send + Sync {
    fn devices(&self) -> Result<Vec<DeviceInfo>>;   // static: index, uuid, name, total mem, driver, cuda version
    fn sample(&self) -> Result<Vec<GpuSample>>;     // one per device
}

pub struct GpuSample {
    pub index: u32, pub uuid: String,
    pub util_gpu_pct: u32, pub util_mem_pct: u32,
    pub mem_used_bytes: u64, pub mem_total_bytes: u64,
    pub temperature_c: u32, pub power_w: f64, pub power_limit_w: f64,
    pub fan_pct: Option<u32>,          // None on passively cooled cards
    pub clock_sm_mhz: u32, pub clock_mem_mhz: u32,
    pub pstate: Option<u8>,
    pub throttle_reasons: Vec<String>,
    pub ecc_errors: Option<u64>,
    pub processes: Vec<ProcSample>,
}

pub struct ProcSample {
    pub pid: u32, pub name: String, pub used_mem_bytes: u64,
    pub kind: ProcKind,                 // Compute | Graphics
}

pub struct Snapshot { pub ts: SystemTime, pub gpus: Vec<GpuSample> }
```

Any field the GPU or driver doesn't support becomes `None` or is skipped. It is never an error. Log each unsupported field once at debug level.

**WSL2:** NVML under WSL2 exposes less than native Linux. Per-process GPU memory in particular may be missing, and PIDs NVML reports may not map to processes visible in `/proc`. Treat these as unsupported fields: show an empty process table with a one-line note rather than an error, and record what WSL2 actually exposes in `docs/decisions.md`.

## Feature specs

### TUI (M2)

The layout is a header bar, one panel per GPU (stacked, scrolling if there are more than fit), a process table, and a footer with key hints.

```
 vramble  host: gpubox  driver 5xx.xx  CUDA 12.x            14:02:11  1s
┌ GPU 0  NVIDIA RTX 3090 ───────────────────────────────────────────────┐
│ Util  ██████████████░░░░░░  71%   ▁▂▄▆█▇▆▅▆▇█  (60s)                  │
│ VRAM  ████████████████░░░░  19.8 / 24.0 GiB                           │
│ Temp  68°C   Power 287 / 350 W   Fan 54%   SM 1860 MHz   P2           │
│ Throttle: none                                                        │
└───────────────────────────────────────────────────────────────────────┘
 PID     GPU  MEM      TYPE  NAME
 41233   0    18.2G    C     python
 3021    0    612M     G     Xorg
 q quit  ↑↓ select  s sort  p pause  g gpu filter  ? help
```

- Sparklines keep a ring buffer of the last 60 samples per GPU for util, VRAM, power and temperature.
- Colour thresholds: util and VRAM turn yellow at 80% and red at 95%. Temperature turns yellow at 75°C and red at 85°C. Make these configurable.
- Keys: `q`/Ctrl-C quits, `↑↓` selects a process, `s` cycles the sort (mem, pid, gpu), `p` pauses, `g` cycles the GPU filter, `?` shows help.
- Rendering must not block on NVML. The UI reads the latest broadcast snapshot. Restore the terminal on panic using a panic hook.
- Below 80 columns, drop the sparklines.

### Prometheus exporter (M3)

Every GPU metric carries the labels `gpu` (index), `uuid` and `name`. Use base units (bytes, watts, celsius, ratio 0–1) and Prometheus naming conventions.

| Metric | Type | Extra labels |
| --- | --- | --- |
| `vramble_gpu_utilization_ratio` | gauge |  |
| `vramble_memory_utilization_ratio` | gauge |  |
| `vramble_memory_used_bytes` / `_total_bytes` | gauge |  |
| `vramble_temperature_celsius` | gauge |  |
| `vramble_power_watts` / `vramble_power_limit_watts` | gauge |  |
| `vramble_fan_speed_ratio` | gauge | (skip if `None`) |
| `vramble_clock_hertz` | gauge | `clock` = `sm`/`mem` |
| `vramble_throttle_active` | gauge 0/1 | `reason` |
| `vramble_ecc_errors_total` | counter | (skip if `None`) |
| `vramble_process_memory_used_bytes` | gauge | `pid`, `process` |
| `vramble_info` | gauge = 1 | `driver_version`, `cuda_version` |
| `vramble_scrape_errors_total` | counter |  |

- Serve the most recent snapshot. A scrape must never trigger an NVML call.
- Drop per-process series when the process exits, so cardinality doesn't grow without bound.
- `/healthz` returns 200 if the last sample is younger than 3 times the interval, and 503 otherwise.
- Ship `deploy/vramble.service` (systemd; WSL2 with systemd enabled works too) and an example Prometheus `scrape_config` snippet in `deploy/prometheus.yml`.

### Recorder and query (M4)

```sql
CREATE TABLE samples (
  ts INTEGER NOT NULL,      -- unix ms
  gpu INTEGER NOT NULL,
  util REAL, mem_used INTEGER, temp INTEGER, power REAL, sm_clock INTEGER,
  PRIMARY KEY (ts, gpu)
) WITHOUT ROWID;
CREATE TABLE proc_samples (ts INTEGER, gpu INTEGER, pid INTEGER, name TEXT, mem_used INTEGER);
```

- Use WAL mode and batch inserts in one transaction per tick. A retention sweep runs hourly and deletes rows older than `--retention`.
- `query` prints min, avg, p95 and max per GPU for util, VRAM, temperature and power over `--since`, plus the top 5 processes by peak memory. `--json` gives the same data as JSON.

### Alerts (M4)

- Each rule has `metric`, `op` (`>`, `<`), `threshold`, `for` (a duration), an optional `gpu` filter and an `action`.
- Each rule moves through three states: OK, then Pending (the condition is true but `for` hasn't elapsed), then Firing. It clears only after the condition has been false for `for`, which gives hysteresis.
- Actions: `log` (the default, to stderr via tracing), `command` (a shell template with `{gpu}`, `{metric}`, `{value}`, `{rule}`), or `webhook` (a JSON POST). Fire on the transition to Firing and again on resolve. Never fire every tick.

## Testing, CI and release

Every test must pass on a machine with no GPU. Real-hardware checks are a separate manual step.

- **Mock backend:** two modes. *Scripted* replays a fixture file of samples. *Random-walk* runs from a seed and is deterministic. Fixtures should include 2 GPUs, one with no fan, one throttling, and process churn.
- **Unit tests:** cover config merging and precedence, alert state transitions (driven by a fake clock), the metric renderer, recorder retention, and query aggregates.
- **Snapshot tests (`insta`):** cover `snapshot` table and JSON output, `/metrics` output, and the TUI rendered into a ratatui `TestBackend` buffer at 120×40 and 70×24.
- **CLI tests (`assert_cmd`):** cover exit codes, `--help`, `check` with `--backend mock`, and `serve` answering `/metrics` and `/healthz` on an ephemeral port.
- **Manual hardware checklist:** keep it in `docs/hardware-check.md`. It covers running `snapshot` and comparing against `nvidia-smi`, running the TUI under a `gpu-burn` or inference load, and scraping `serve` from a local Prometheus.

**CI (GitHub Actions):** `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, and `cargo deny check`. Run on stable, plus MSRV declared in `Cargo.toml`.

**Release:** use `cargo-dist` (or a tag-triggered workflow) to build `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` tarballs. NVML comes from the installed driver and must not be bundled. The README covers install (including WSL2 notes), a screenshot or GIF of the TUI, the metrics list, and Prometheus scrape setup.

## Instructions for the building agent

Build M1 to M4 in order. Stop at the end of each milestone with a short report on what works, what was deferred, and any spec deviations, then wait for a go-ahead.

**Working order inside each milestone**

1. Write or extend the mock fixtures and tests first, then the implementation.
2. Keep `main.rs` thin. All logic goes in modules that can be tested without a terminal or network.
3. Run `cargo fmt`, `clippy -D warnings` and `cargo test` before calling a milestone done.
4. Commit in small, logical commits with conventional messages (`feat(tui): ...`). Tag `v0.1.0` after M2 and `v0.2.0` after M4.

**Constraints**

- Use no `unsafe` beyond what `nvml-wrapper` requires internally.
- Avoid `unwrap()`/`expect()` outside tests and startup invariants. Errors should say what to do, for example "NVML not found: install the NVIDIA driver or run with --backend mock".
- Make NVML calls only from the sampler task, using `spawn_blocking` if needed. One failing device or field must not take down the sample for the others.
- Idle cost: `serve` at a 5 s interval should use under 1% of one CPU core and under 30 MB RSS.
- If a spec detail turns out to be wrong for the real API (for example a field NVML doesn't expose), choose the closest sensible behaviour, note it in `docs/decisions.md`, and keep going.

**Definition of done (whole project)**

- [ ] Every milestone's "done when" from the Scope table is met
- [ ] CI is green, and all tests pass on a machine with no GPU
- [ ] The README has install steps, a TUI screenshot or GIF, the metrics list and Prometheus scrape setup
- [ ] `deploy/` contains a working systemd unit and a Prometheus scrape example
- [ ] `docs/hardware-check.md` has been run once on real hardware, with results noted

**Owner decisions**

- **Name:** the project is `vramble`. The license is dual MIT/Apache-2.0 unless the owner says otherwise.
- **Exporter port:** `9393`.
- **Push notifications:** don't build a dedicated integration. The `webhook` alert action is enough, because ntfy, Gotify and similar services accept a plain HTTP POST. Add a README example that points the webhook at ntfy.
