# vramble

NVIDIA GPU telemetry from NVML in a single Rust binary: a live terminal dashboard, a Prometheus exporter, and a SQLite recorder. It's for desktop workstations running Linux or WSL2, as something nicer than `watch nvidia-smi` and lighter than DCGM plus Grafana.

> Status: early development. `snapshot` and `check` work; the TUI, exporter and recorder are on the way.

## Install

```sh
cargo install --path .
```

Needs the NVIDIA driver at runtime (`libnvidia-ml.so.1`). Nothing CUDA-related is needed to build. On WSL2, the Windows NVIDIA driver provides the library under `/usr/lib/wsl/lib`.

## Usage

```sh
vramble check              # diagnose the NVML setup
vramble snapshot           # one reading as a table
vramble snapshot --json    # ... or JSON
vramble snapshot --gpu 0 --no-procs
```

Exit codes: `0` OK, `1` runtime error, `2` usage error, `3` NVML unavailable.

### WSL2 notes

NVML under WSL2 lists CUDA processes started inside WSL, but cannot attribute GPU memory to them. Those rows show `-` for memory.

## Development

Every test runs without a GPU using the mock backend:

```sh
cargo test
vramble --backend mock snapshot                 # built-in two-GPU fixture
vramble --backend mock --mock-seed 42 snapshot  # deterministic random walk
```

## License

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
