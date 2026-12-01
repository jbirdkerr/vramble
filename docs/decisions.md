# Decisions and spec deviations

Each entry records where the build differs from or fills a gap in [`spec.md`](spec.md), and why.

## Scope

- **No Kubernetes (2026-11-22, owner decision).** The target is a desktop workstation, native Linux or WSL2, with no k3s. The `pod` field, cgroup lookup, POD column and label, DaemonSet and GHCR container image are removed from the spec. M3 ships a systemd unit and a Prometheus scrape example instead.

## Data model

- **Most sample fields are `Option`.** The spec typed `util_*`, `temperature_c`, `power_*` and the clocks as plain numbers, but it also says unsupported fields become `None`, never an error. NVML can return `NotSupported` for any of them, so they are `Option`. Only `index`, `uuid` and memory used/total are required: if `memory_info` fails, the device is left out of that sample (logged) and the other devices are still reported.
- **`ProcSample::used_mem_bytes` is `Option<u64>`.** Under WSL2 (WDDM), NVML reports per-process memory as "not available". This was confirmed on the RTX 5060 Ti with driver 610.74. The process is still listed, with `-` for memory.
- **`util_mem_pct` is memory-controller utilization** (NVML `utilization.memory`), not used/total. Used/total is `GpuSample::mem_used_ratio()`.
- **ECC is `Option<EccErrors { corrected, uncorrected }>`**, using lifetime aggregate counters, instead of one `u64`. The exporter will add a `type` label. `None` when ECC is off or unsupported, which covers every consumer card.
- **Throttle reasons** are NVML's bitmask flag names in lowercase (`sw_power_cap`, `hw_slowdown`, …). `gpu_idle` stays in the data, but human output shows `idle` instead of listing it as throttling.
- **`fan_pct`** is the mean across all fans, and `None` when the card reports zero fans.
- **`DeviceInfo::cuda_version`** is `Option<String>` formatted `major.minor`.

## Backends

- **NVML library name.** `nvml-wrapper` loads `libnvidia-ml.so` by default, which usually exists only with driver dev packages. vramble loads `libnvidia-ml.so.1` (present on any driver install and on WSL2 under `/usr/lib/wsl/lib`). The hidden flag `--nvml-lib` / `VRAMBLE_NVML_LIB` overrides it, and tests use it to simulate a missing library (exit 3).
- **Mock selection.** `--backend mock` replays a built-in fixture (`src/backend/fixtures/default.json`). The hidden flags `--mock-fixture <path>` and `--mock-seed <n>` choose a fixture file or the deterministic random walk. All have `VRAMBLE_*` env equivalents.
- **Process names** come from `/proc/<pid>/comm`, falling back to the `argv[0]` basename and then `?`. Under WSL2, NVML reports Linux-side PIDs for CUDA processes started in WSL, so names resolve; `nvidia-smi` shows them as "Not Found".

## CLI

- **`snapshot --json` shape:** `{ timestamp_ms, driver_version, cuda_version, gpus: [ { name, …GpuSample } ] }`.
- **Commands from later milestones** (`serve`, `record`, `query`) exit 2 with a "not implemented yet" message until their milestone.
- **`tui` needs a terminal.** With stdout redirected it exits 2 and points to `vramble snapshot`.
- **`--color auto`** respects `NO_COLOR` in the TUI and checks for a terminal on stderr when logging.

## Config (M2)

- **Interval keys per command.** The top-level `interval` is the TUI refresh, as in the spec example, with a default of `1s`. `serve` and `record` read `[serve] interval` and `[record] interval` (default `5s`), so one file can hold all three.
- **Environment variables** are `VRAMBLE_INTERVAL`, `VRAMBLE_SERVE_LISTEN`, `VRAMBLE_SERVE_INTERVAL`, `VRAMBLE_RECORD_DB`, `VRAMBLE_RECORD_INTERVAL` and `VRAMBLE_RECORD_RETENTION`, plus `VRAMBLE_CONFIG` for the file path. They are merged in `config.rs` rather than through clap's `env`, so precedence (flags > env > file > defaults) lives in one place and is unit tested.
- **Unknown keys are errors** (`deny_unknown_fields`), so a typo like `intervall` fails loudly instead of being ignored. Bad config is a usage error (exit 2) that names the file.
- **Colour thresholds** go in `[tui.thresholds]`: `util_warn`/`util_crit`, `mem_warn`/`mem_crit` and `temp_warn`/`temp_crit`, defaulting to 80/95, 80/95 and 75/85.
- **Intervals must be at least 100ms.**
- **`[[alerts]]`** is accepted and kept as raw TOML until the alert engine (M4) parses it.

## TUI (M2)

- **Sparklines for all four series** (util, VRAM %, temperature, power) sit in a right-hand column of each GPU panel, rather than only the util sparkline shown in the spec mockup. To make room, the left column is 50 wide: SM clock and pstate move to line 4 next to the throttle status.
- **Throttle reasons use short labels** in the TUI (`power-cap`, `thermal`, `hw-slowdown`, …) so several fit on one line. `snapshot` and JSON keep the full NVML names.
- **Extra keys:** `PgUp`/`PgDn` scroll GPU panels when they don't all fit (the panel shows "N more GPU(s)"), `Esc` clears the process selection, and `j`/`k` alias the arrows. Any key closes help.
- **Pause** freezes both the display and sparkline history; samples that arrive while paused are dropped.
- **Selection follows the PID** across refreshes and re-sorts, and clears when the process exits.
- **Logs while the TUI runs** go to an in-memory buffer instead of stderr. The newest line shows in the footer, and everything is printed to stderr after the terminal is restored.
- **The header clock** shows the time of the displayed sample in the system time zone, using `jiff` (chrono is unmaintained).
- **Terminal restore on panic** comes from `ratatui::init()`, which installs a panic hook that restores the terminal first. SIGTERM and SIGHUP also quit cleanly.

## Exporter (M3)

- **Hand-rolled text format 0.0.4** instead of `prometheus-client`, which the spec allows. Each scrape renders the latest snapshot from scratch, so series for exited processes vanish after the next sample and there is no registry state that could leak.
- **Every GPU series carries `gpu`, `uuid` and `name`**, including `vramble_info`, which is one series per GPU with `driver_version` and `cuda_version` added.
- **`vramble_throttle_active` always exports every known reason** (the nine NVML flags, including `gpu_idle`) as 0 or 1, plus any unknown active reason as 1. Series don't appear and disappear as throttling changes, and `max by (reason)` works.
- **`vramble_ecc_errors_total` has a `type="corrected|uncorrected"` label** and is skipped when ECC is unsupported.
- **`vramble_process_memory_used_bytes` skips processes with no memory attribution.** On WSL2 that means no per-process series at all, because a value of 0 or NaN would mislead.
- **`vramble_scrape_errors_total`** counts failed sampler attempts. HTTP scrapes never touch NVML, so they can't fail that way.
- **Two extra metrics:** `vramble_performance_state` (P-state number) and `vramble_last_sample_timestamp_seconds`, for alerting on staleness from Prometheus.
- **`/healthz` returns 503 until the first sample lands**, then follows the 3× interval rule.
- **Startup banner:** `serve` prints `vramble serving http://ADDR/metrics every 5s` to stdout. It goes to the journal under systemd, and lets tests find a port-0 address. If the port is busy it exits 1 with "cannot listen on ADDR".
- **Single-threaded Tokio runtime for `serve`.** That's enough for occasional scrapes and keeps memory low. NVML calls still run on the blocking pool.
- **The RSS limit (<30 MB) is met by vramble, but not by NVML on WSL2.** `serve` uses about 4.5 MB RSS with the mock backend. With NVML on WSL2 it is about 30.5 MB, of which about 26 MB is the driver: WSL's `libnvidia-ml` loads `libcuda` and allocates around 19 MB of anonymous memory during init. vramble's own heap is about 0.2 MB, and limiting malloc arenas changes nothing. Native Linux NVML doesn't take the WDDM/`libcuda` path, so it should come in lower, but that isn't verified (no native box). CPU is about 0.01%.
- **No `--gpu` filter on `serve`.** The spec doesn't list one, and Prometheus can filter on the `gpu` label.
- **systemd unit:** `DynamicUser` plus `SupplementaryGroups=video` for `/dev/nvidia*`, and broad sandboxing (`ProtectSystem=strict`, `MemoryDenyWriteExecute`, empty capability set, address-family allowlist), with `MemoryMax=128M` as a guard rail. On WSL2 the GPU is `/dev/dxg`, which needs no group.
- **Prometheus example:** `deploy/prometheus.yml` instead of the dropped DaemonSet. Its comment covers Prometheus in Docker, where `localhost` isn't the host and the target must be `host.docker.internal:9393`.

## Recorder and query (M4)

- **Schema matches the spec**, plus:
  - a `gpus (gpu, uuid, name, mem_total)` table, so `query` can name GPUs;
  - an index on `proc_samples(ts)`, so retention deletes don't scan the table;
  - `PRAGMA user_version` for future migrations, so an older vramble refuses a newer database.
- **Stored units:** `util` is a percentage (0–100), `mem_used` is bytes, `temp` is °C and `power` is W. Unsupported fields are NULL.
- **Writes:** `INSERT OR REPLACE` on `(ts, gpu)`, one transaction per tick, WAL with `synchronous=NORMAL`. A dedicated writer thread owns the connection, so SQLite I/O never blocks the async runtime.
- **Retention** runs at startup and then hourly, followed by `wal_checkpoint(TRUNCATE)` so disk use follows retention.
- **Size:** a synthetic day at 5 s with 2 GPUs and 3 processes comes to 3.9 MB, covered by a unit test asserting < 50 MB.
- **`query --since` defaults to `1h`**, and the window ends now. p95 uses the nearest-rank method and is computed in Rust, since SQLite has no percentile function.
- **Top processes** are grouped by `(pid, name, gpu)` and ranked by peak memory. Processes with no memory data (WSL2) sort last, then by how long they were seen. In reports, durations are rounded to whole seconds.

## Alerts (M4)

- **Metric names** are the `GpuSample` field names, plus derived `mem_used_pct`, `ecc_corrected`, `ecc_uncorrected` and `throttled` (1 when any reason other than `gpu_idle` is active). An unknown metric lists the valid ones.
- **`op`** is only `>` or `<`, as in the spec. `for` defaults to `0s`, which fires and resolves on the first sample. `gpu` takes an index or a list. `name` is optional and defaults to e.g. `temperature_c > 83`.
- **Hysteresis is symmetric:** the same `for` applies on the way up and on the way down. A missing value (field unsupported) leaves the state unchanged instead of counting as "false".
- **Evaluation runs on every sample**, so `for` is effectively rounded up to the command's interval.
- **Alerts run in `serve`, `record` and `tui`.** The TUI shows firing alerts in red in the footer, and the `log` action's lines go to the TUI's log buffer like other logs.
- **`log` writes both transitions at warn level**, so they show at the default log level.
- **`command`** runs through `sh -c`. Besides the spec's `{gpu}`, `{metric}`, `{value}` and `{rule}`, it fills `{threshold}`, `{state}`, `{name}` and `{uuid}`, and sets `VRAMBLE_ALERT_*` env vars. Each action runs on its own thread, and failures are logged, never fatal.
- **`webhook`** POSTs JSON: `rule, state, gpu, uuid, gpu_name, metric, op, threshold, value, for, timestamp, message`. It uses `ureq` with rustls and a 10 s timeout, with no retries. `format = "text"` sends only the message as `text/plain` with a `Title` header, which is what ntfy and Gotify display best (owner decision: no dedicated integration).
- **MSRV 1.89.** rusqlite 0.40 bundles SQLite 3.53, which is affected by RUSTSEC-2026-0459 (uninitialized page-cache reads with a crafted `-wal` file). The fix is in rusqlite 0.41+, which needs Rust 1.89, so MSRV went from 1.88 to 1.89 rather than shipping the vulnerable SQLite.

## Dependencies and tooling

- **`humantime` / `humantime-serde` replaced by `src/duration.rs`.** cargo-deny reports RUSTSEC-2026-0542 (humantime unmaintained, no fixed version). The parser is about 40 lines, handles `500ms`, `5s`, `1h30m`, `7d` and `1w`, and is unit tested. `config::duration_str` is the serde adapter that replaces `humantime-serde`.
- **MSRV started at 1.85** (edition 2024) in M1 and went to 1.88 in M2, because ratatui 0.30, the current release, needs 1.88. It is now 1.89; see "MSRV 1.89" under Alerts (M4).
- **The `snapshot --json` test redacts the timestamp by hand** rather than with insta's `redactions` feature, which pulls in `pest` and `psm` for a single field.

## Release

- **A hand-written tag workflow instead of `cargo-dist`.** The spec allows either. `.github/workflows/release.yml` is about 100 lines, so there is no generated config to regenerate when dist changes. A `v*.*.*` tag builds x86_64 and aarch64 `-unknown-linux-gnu` tarballs and publishes a GitHub release with `.sha256` files. Running the workflow by hand builds the tarballs as artifacts only, as a dry run.
- **Builds run on `ubuntu-22.04`** so the binaries need glibc 2.35 or newer, not the 2.39 of the newest runner. aarch64 is cross-compiled with `gcc-aarch64-linux-gnu`, because rusqlite's bundled SQLite and ring compile C. NVML is loaded with `dlopen` at runtime and is never linked or bundled.
- **The tag must match `Cargo.toml`.** The release job fails if `vX.Y.Z` differs from the crate version. `v0.1.0` and `v0.2.0` were tagged while `Cargo.toml` still said `0.1.0`, so `vramble --version` printed `0.1.0` in both. Those two stay tags without GitHub releases; `v0.2.1` (2026-12-01) is the first release with binaries.
- **Release notes come from `CHANGELOG.md`** (Keep a Changelog format) instead of `gh release create --generate-notes`. vramble is developed with direct commits rather than pull requests, so generated notes would only hold a compare link. `scripts/release-notes.sh` extracts the version's section, and the workflow fails before building if it is missing, on manual dry runs as well as tag pushes. The full process is in [`releasing.md`](releasing.md).
