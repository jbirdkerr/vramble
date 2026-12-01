# Changelog

All notable changes to vramble are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Prometheus metric and label names, the `snapshot --json` shape, exit codes, config keys and the database schema count as public API.

The release workflow publishes the section for the tagged version as the GitHub release notes; see [docs/releasing.md](docs/releasing.md).

## [Unreleased]

## [0.2.1] - 2026-12-01

The first release with prebuilt binaries. vramble's behavior is the same as 0.2.0.

### Added

- Prebuilt x86_64 and aarch64 Linux tarballs (glibc 2.35+) with `.sha256` files, attached to each GitHub release by a tag-triggered workflow.
- An animated dashboard recording in the README, and `scripts/record-tui-gif.sh` to regenerate it.
- This changelog and a release guide in `docs/releasing.md`.

### Fixed

- `vramble --version` now reports the release version. The `v0.1.0` and `v0.2.0` builds both printed `0.1.0`.

## [0.2.0] - 2026-11-22

### Added

- `vramble serve`: Prometheus `/metrics` (text format 0.0.4) and `/healthz`. Scrapes read the latest sample and never call NVML.
- A hardened systemd unit (`deploy/vramble.service`) and a Prometheus scrape example (`deploy/prometheus.yml`).
- `vramble record`: samples to SQLite in WAL mode, with a retention sweep at startup and every hour.
- `vramble query`: min/avg/p95/max per GPU and top processes for a time window, as a table or `--json`.
- Threshold alerts with hysteresis (OK, Pending, Firing) in `serve`, `record` and the dashboard, with `log`, `command` and `webhook` actions. `format = "text"` suits ntfy and Gotify.

### Changed

- The minimum supported Rust version is 1.89, for rusqlite 0.41 (RUSTSEC-2026-0459 in the SQLite bundled with 0.40).

## [0.1.0] - 2026-11-22

### Added

- NVML and mock backends. The mock replays a JSON fixture or runs a seeded random walk, so everything works without a GPU.
- `vramble check` and `vramble snapshot` (table or `--json`).
- The live dashboard (`vramble` or `vramble tui`): per-GPU panels with sparklines, a sortable process table, pause, GPU filter and help.
- TOML config with `VRAMBLE_*` environment overrides.

[Unreleased]: https://github.com/jbirdkerr/vramble/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/jbirdkerr/vramble/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/jbirdkerr/vramble/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/jbirdkerr/vramble/releases/tag/v0.1.0
