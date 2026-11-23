# Decisions and spec deviations

Each entry records where the build differs from or fills a gap in `spec.md`, and why.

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

## Dependencies and tooling

- **`humantime` / `humantime-serde` replaced by `src/duration.rs`.** cargo-deny reports RUSTSEC-2026-0542 (humantime unmaintained, no fixed version). The parser is about 40 lines, handles `500ms`, `5s`, `1h30m`, `7d` and `1w`, and is unit tested. `config::duration_str` is the serde adapter that replaces `humantime-serde`.
- **MSRV is 1.88** (edition 2024). It started at 1.85 in M1, but ratatui 0.30, the current release, needs 1.88. The spec asks for current crate versions, and 1.88 dates from mid-2025.
- **The `snapshot --json` test redacts the timestamp by hand** rather than with insta's `redactions` feature, which pulls in `pest` and `psm` for a single field.
