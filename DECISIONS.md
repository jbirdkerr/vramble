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
- **Commands from later milestones** (`tui`, `serve`, `record`, `query`) exit 2 with a "not implemented yet" message until their milestone.
- **Config file loading is deferred to M2.** `--config` is accepted but unused until then. M1's only commands (`snapshot`, `check`) have no settings the config file covers.

## Dependencies and tooling

- **`humantime` / `humantime-serde` replaced by `src/duration.rs`.** cargo-deny reports RUSTSEC-2026-0542 (humantime unmaintained, no fixed version). The parser is about 40 lines, handles `500ms`, `5s`, `1h30m`, `7d` and `1w`, and is unit tested. A small serde helper will replace `humantime-serde` when config lands.
- **MSRV is 1.85** (edition 2024). insta's `redactions` feature would pull in `pest`, then `psm`, then `ar_archive_writer`, which needs 1.88 for let-chains. The one JSON redaction is done by hand instead.
