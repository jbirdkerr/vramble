# vramble

NVIDIA GPU telemetry from NVML in a single Rust binary: a live terminal dashboard, a Prometheus exporter, and a SQLite recorder. It's for desktop workstations running Linux or WSL2, as something nicer than `watch nvidia-smi` and lighter than DCGM plus Grafana.

![vramble dashboard: two GPU panels with usage bars and sparklines, a process table, and the help popup](docs/tui.gif)

*The dashboard against the built-in mock backend (`vramble --backend mock --mock-seed 1`), showing two GPUs, one power-capped. Regenerate it with `scripts/record-tui-gif.sh`.*

On real hardware, an RTX 5060 Ti under a CUDA load (WSL2):

```text
 vramble  host: jk-desktop  driver 610.74  CUDA 13.3                                               22:32:05  1s
┌ GPU 0  NVIDIA GeForce RTX 5060 Ti ───────────────────────────────────────────────────────────────────────────┐
│Util  ████████████████████   99%                                     ▁████████████████████▇█████████████ util │
│VRAM  ██████░░░░░░░░░░░░░░  2.5 / 8.0 GiB                            ▂▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▃▂▃▃▃▃▃▃▃▃▃▃▃▃▃ vram │
│Temp  64°C   Power 121 / 180 W   Fan 34%                             ▄▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅▅ temp │
│SM 2797 MHz   P0   Throttle: none                                    ▂▅▆▆▆▆▆▆▆▆▆▅▆▆▆▆▆▆▆▆▆▆▅▆▆▆▆▆▆▆▆▆▅▆▆ power│
└──────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
 PID      GPU  MEM      TYPE  NAME
 3272042  0    -        C     burn
 q quit  ↑↓ select  s sort:mem  p pause  g gpu:all  ? help
```

## Install

Prebuilt tarballs for x86_64 and aarch64 Linux (glibc 2.35+) are attached to each [GitHub release](../../releases), starting with v0.2.1. Each has a `.sha256` file beside it:

```sh
sha256sum -c vramble-*-x86_64-unknown-linux-gnu.tar.gz.sha256
tar xzf vramble-*-x86_64-unknown-linux-gnu.tar.gz
sudo install -m 0755 vramble-*/vramble /usr/local/bin/vramble
```

What changed in each version is in [CHANGELOG.md](CHANGELOG.md).

Or build from source (Rust 1.89+):

```sh
cargo install --path .
```

Needs the NVIDIA driver at runtime (`libnvidia-ml.so.1`). Nothing CUDA-related is needed to build. On WSL2, the Windows NVIDIA driver provides the library under `/usr/lib/wsl/lib`.

## Usage

```sh
vramble                    # live dashboard (same as `vramble tui`)
vramble tui --interval 500ms --gpu 0
vramble check              # diagnose the NVML setup
vramble snapshot           # one reading as a table
vramble snapshot --json    # ... or JSON
vramble snapshot --gpu 0 --no-procs
vramble serve              # Prometheus exporter on :9393
vramble record             # sample to SQLite every 5s
vramble query --since 24h  # summarize what was recorded
```

Exit codes: `0` OK, `1` runtime error, `2` usage error, `3` NVML unavailable.

## Dashboard

Dashboard keys: `q`/Ctrl-C quit, `↑↓` select a process, `s` cycle sort (mem, pid, gpu), `p` pause, `g` cycle the GPU filter, `PgUp`/`PgDn` scroll GPU panels, `?` help.

## Prometheus exporter

```sh
vramble serve                         # 0.0.0.0:9393, samples every 5s
vramble serve --listen 127.0.0.1:9393 --interval 10s
curl -s localhost:9393/metrics
curl -s localhost:9393/healthz        # 200 if a sample landed within 3 intervals, else 503
```

Scrapes only read the latest sample and never call NVML. To run it as a service, see `deploy/vramble.service` (install steps are in the file). For a scrape config, see `deploy/prometheus.yml`.

Every GPU metric has the labels `gpu` (index), `uuid` and `name`. Units are base units.

| Metric | Type | Extra labels |
| --- | --- | --- |
| `vramble_gpu_utilization_ratio` | gauge | |
| `vramble_memory_utilization_ratio` | gauge | (memory-controller activity, not occupancy) |
| `vramble_memory_used_bytes`, `vramble_memory_total_bytes` | gauge | |
| `vramble_temperature_celsius` | gauge | |
| `vramble_power_watts`, `vramble_power_limit_watts` | gauge | |
| `vramble_fan_speed_ratio` | gauge | (absent on passively cooled cards) |
| `vramble_performance_state` | gauge | |
| `vramble_clock_hertz` | gauge | `clock` = `sm` / `mem` |
| `vramble_throttle_active` | gauge 0/1 | `reason` |
| `vramble_ecc_errors_total` | counter | `type` = `corrected` / `uncorrected` (absent without ECC) |
| `vramble_process_memory_used_bytes` | gauge | `pid`, `process` |
| `vramble_info` | gauge = 1 | `driver_version`, `cuda_version` |
| `vramble_last_sample_timestamp_seconds` | gauge | (no GPU labels) |
| `vramble_scrape_errors_total` | counter | (no GPU labels) |

## Recording and querying

```sh
vramble record                                  # ~/.local/share/vramble/vramble.db, every 5s, keep 7d
vramble record --db /var/lib/vramble/gpu.db --interval 10s --retention 30d
vramble query --since 24h                       # min/avg/p95/max per GPU + top processes
vramble query --since 1h --gpu 0 --json
```

```text
Last 1h (1m11s of data)

GPU 0  NVIDIA GeForce RTX 5060 Ti  (70 samples)
             MIN      AVG      P95      MAX
  util        0%      56%     100%     100%
  vram   6.2 GiB  6.9 GiB  7.3 GiB  7.3 GiB
  temp      38°C     50°C     60°C     60°C
  power     17 W     72 W    118 W    120 W

Top 5 processes by peak memory
  PID      GPU  PEAK  SEEN   NAME
  3241569  0    -     1m11s  ollama
  3253000  0    -     11s    burn
```

SQLite runs in WAL mode, so `query` can read while `record` writes. A day at 5 s takes about 4 MB for two busy GPUs. Old rows are deleted at startup and every hour.

## Alerts

Rules in the config file run inside `serve`, `record` and the dashboard, where firing alerts appear in red in the footer. A rule moves OK → Pending → Firing once its condition has held for `for`. It clears only after the condition has been false for `for` again, so values hovering around the threshold don't flap. Actions run once when a rule fires and once when it resolves, never on every sample.

```toml
[[alerts]]
name = "hot"
metric = "temperature_c"      # see the list below
op = ">"                      # ">" or "<"
threshold = 83
for = "30s"                   # default 0s
gpu = 0                       # optional: an index or a list, e.g. [0, 1]
action = { command = "notify-send 'GPU {gpu} hot: {value}C'" }
```

- **Actions:**
  - `"log"` (the default) writes a warning to stderr.
  - `{ command = "..." }` runs through `sh -c`. The placeholders `{rule}`, `{state}`, `{gpu}`, `{name}`, `{uuid}`, `{metric}`, `{value}` and `{threshold}` are filled in, and the same values are set as `VRAMBLE_ALERT_*` environment variables.
  - `{ webhook = "https://..." }` POSTs a JSON body. Add `format = "text"` to send only the message as plain text.
- **Metrics:** `util_gpu_pct`, `util_mem_pct`, `mem_used_bytes`, `mem_used_pct`, `temperature_c`, `power_w`, `fan_pct`, `clock_sm_mhz`, `clock_mem_mhz`, `ecc_corrected`, `ecc_uncorrected`, `throttled` (1 when throttled for any reason other than idle).

### Push notifications with ntfy

[ntfy](https://ntfy.sh) and Gotify accept a plain HTTP POST, so a text webhook is enough. vramble also sets a `Title` header, which ntfy shows as the notification title.

```toml
[[alerts]]
name = "gpu-hot"
metric = "temperature_c"
op = ">"
threshold = 83
for = "1m"
action = { webhook = "https://ntfy.sh/pick-a-long-random-topic", format = "text" }
```

Subscribe to the topic in the ntfy app. You'll get `[FIRING] gpu-hot: GPU 0 temperature_c = 86 (> 83 for 1m)`, and a matching `[RESOLVED]` once it cools down.

## Configuration

Optional TOML at `$XDG_CONFIG_HOME/vramble/config.toml` (or `--config <path>`). Precedence: flags, then `VRAMBLE_*` environment variables, then the file, then defaults.

```toml
interval = "1s"          # dashboard refresh

[tui.thresholds]         # yellow at *_warn, red at *_crit
util_warn = 80
util_crit = 95
mem_warn = 80
mem_crit = 95
temp_warn = 75
temp_crit = 85

[serve]
listen = "0.0.0.0:9393"
interval = "5s"

[record]
db = "~/.local/share/vramble/vramble.db"
interval = "5s"
retention = "7d"
```

### WSL2 notes

NVML under WSL2 lists CUDA processes started inside WSL, but cannot attribute GPU memory to them. Those rows show `-` for memory, and `vramble_process_memory_used_bytes` has no series. To run `serve` under systemd in WSL2, enable systemd in `/etc/wsl.conf` (`[boot]` then `systemd=true`).

## Development

Every test runs without a GPU using the mock backend:

```sh
cargo test
vramble --backend mock snapshot                 # built-in two-GPU fixture
vramble --backend mock --mock-seed 42 snapshot  # deterministic random walk
```

## Design docs

- [docs/spec.md](docs/spec.md): the original build spec
- [docs/decisions.md](docs/decisions.md): where and why the build departs from the spec
- [docs/hardware-check.md](docs/hardware-check.md): the manual real-GPU checklist and its results
- [docs/releasing.md](docs/releasing.md): versioning and how to cut a release
- [CHANGELOG.md](CHANGELOG.md): what changed in each release

## License

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
