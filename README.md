# vramble

NVIDIA GPU telemetry from NVML in a single Rust binary: a live terminal dashboard, a Prometheus exporter, and a SQLite recorder. It's for desktop workstations running Linux or WSL2, as something nicer than `watch nvidia-smi` and lighter than DCGM plus Grafana.

> Status: early development. The TUI, the exporter, `snapshot` and `check` work. The recorder and alerts are next.

## Install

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

## License

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
