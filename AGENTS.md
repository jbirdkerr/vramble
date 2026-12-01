# AGENTS.md

Guidance for AI agents working in this repository. For the user-facing overview, see [`README.md`](README.md).

## Verify current behavior

- Treat the source, tests and `.github/workflows/ci.yml` as the record of what vramble does today.
- [`docs/spec.md`](docs/spec.md) is the original build spec. It describes intent, not current behavior.
- Where the build departs from the spec, [`docs/decisions.md`](docs/decisions.md) records what changed and why. Read it before "fixing" something that looks like a spec violation; it is probably deliberate.
- [`docs/hardware-check.md`](docs/hardware-check.md) is the only record of behavior on a real GPU. CI has no GPU.
- [`CHANGELOG.md`](CHANGELOG.md) lists user-visible changes per release; [`docs/releasing.md`](docs/releasing.md) is the release process.

## Project map

| Path | Role |
| --- | --- |
| `src/main.rs` | Parses arguments, sets up logging, maps errors to exit codes. Keep it thin. |
| `src/cli.rs` | clap derive structs. Hidden flags: `--backend`, `--nvml-lib`, `--mock-fixture`, `--mock-seed`. |
| `src/commands.rs` | One function per subcommand; builds the runtime and wires sampler, sinks and alerts together. |
| `src/config.rs` | TOML config, `VRAMBLE_*` env overrides, and flag overrides, with precedence tests. |
| `src/model.rs` | `Snapshot`, `GpuSample`, `ProcSample`, `DeviceInfo`. Unsupported fields are `Option`. |
| `src/backend/` | `Backend` trait, NVML backend, and mock backend (scripted fixture or seeded random walk). |
| `src/sampler.rs` | The only caller of `Backend::sample`. Polls on an interval and broadcasts `Arc<Snapshot>`. |
| `src/sinks/tui/` | Dashboard: `app.rs` (state and keys, no I/O), `ui.rs` (pure render), `widgets.rs`, `tests.rs`. |
| `src/sinks/exporter.rs` | `/metrics` (hand-rolled text format 0.0.4) and `/healthz` via axum. |
| `src/sinks/recorder.rs` | SQLite writer thread, schema, retention sweep. |
| `src/sinks/alerts.rs` | Rule parsing, OK/Pending/Firing state machine, log/command/webhook actions. |
| `src/query.rs` | Aggregates for `vramble query`. |
| `src/render.rs` | `snapshot` table and JSON output. |
| `src/duration.rs` | In-house duration parser (replaces the unmaintained `humantime`). |
| `src/logging.rs` | stderr logging, or an in-memory buffer while the TUI owns the terminal. |
| `src/procs.rs` | PID to process name via `/proc`. |
| `tests/` | End-to-end tests of the binary: `cli.rs`, `serve.rs`, `record.rs`. |
| `deploy/` | Hardened systemd unit and a Prometheus scrape example. |
| `scripts/record-tui-gif.sh` | Regenerates `docs/tui.gif` (tmux + asciinema + agg, mock backend). Rerun it after visible TUI changes. |
| `scripts/release-notes.sh` | Prints a version's `CHANGELOG.md` section; the release workflow uses it for the release notes and fails without one. |
| `.github/workflows/release.yml` | Tag `vX.Y.Z` (must equal the `Cargo.toml` version and have a `CHANGELOG.md` section) to publish x86_64/aarch64 Linux tarballs. Steps are in `docs/releasing.md`. |

## Architecture rules

These come from the spec and the decisions log. Keep them unless the owner agrees to change them.

- **One path to the GPU.** Only the sampler calls `Backend::sample`, on the blocking pool. Sinks consume broadcast snapshots and never touch the backend. A `/metrics` scrape must never trigger an NVML call.
- **Missing data is not an error.** A field the GPU or driver doesn't support becomes `None` and is logged once at debug level. One failing device or field must not take down the sample for the others.
- **Everything runs without a GPU.** Every feature must work against `--backend mock`, and every test must pass on a machine with no GPU. When adding a field or behavior, extend the fixture in `src/backend/fixtures/default.json` and write the test first.
- **Logic stays testable.** Put logic in modules that run without a terminal or network. The TUI renders from `App` state alone, and the alert engine takes the current time as an argument (tests use a fake clock).
- **Logs never write into the TUI.** In TUI mode they go to `LogBuffer` and print after the terminal is restored.
- **vramble is read-only.** It never changes GPU settings (power limits, clocks, etc.).

## Working agreements

- **No `unsafe`** (`#![forbid(unsafe_code)]` is set). Avoid `unwrap()`/`expect()` outside tests and startup invariants.
- **Errors say what to do next**, for example "NVML not found: install the NVIDIA driver … or run with --backend mock".
- **Keep exit codes stable:** 0 OK, 1 runtime error, 2 usage or config error, 3 NVML unavailable.
- **Log spec changes.** If a spec detail turns out wrong for the real API, pick the closest sensible behavior and add an entry to `docs/decisions.md`. Do the same for any other deliberate departure from the spec.
- **Dependencies:** use current stable crate versions. New dependencies must pass `cargo deny check` (licenses are allowlisted in `deny.toml`; advisories fail the build). If a fix for an advisory needs a newer Rust, raising the MSRV is acceptable. Update `rust-version` in `Cargo.toml` and the MSRV entry in `ci.yml` together, and note it in `docs/decisions.md`.
- **Metric names are API.** Renaming or removing a Prometheus metric or label breaks users' dashboards, so treat it as a breaking change and call it out.
- **Database schema changes** bump `SCHEMA_VERSION` in `recorder.rs` and need a migration path for existing databases.
- **Changelog:** add every user-visible change under `## [Unreleased]` in `CHANGELOG.md` in the same commit, and mark breaking changes (see `docs/releasing.md` for what counts as public API).
- **Releases** follow `docs/releasing.md`. Bumping the version, tagging and pushing a tag need the owner's go-ahead.
- **Commits** are small and use conventional messages (`feat(tui): ...`, `fix(exporter): ...`, `docs: ...`). Push only when the owner asks.
- **Licensing:** the project is MIT OR Apache-2.0.

## Validation

Run what covers the files you changed, and don't claim a check ran unless it did. CI (`.github/workflows/ci.yml`) runs all of these:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo deny check
cargo +1.89 test --locked      # MSRV; keep in sync with rust-version in Cargo.toml
```

- **Snapshot tests** use `insta` (snapshots live next to the code in `snapshots/` directories). After an intended output change, regenerate with `INSTA_UPDATE=always cargo test`, then review every changed `.snap` file before committing. Never accept snapshots blindly.
- **promtool tests:** the exporter tests check `/metrics` with `promtool check metrics` when `promtool` is on `PATH`, and skip with a message otherwise. CI installs it.
- **TUI changes:** besides the `TestBackend` snapshot tests (120×40 and 70×24), run the dashboard in a real terminal, or a detached `tmux` session, against `--backend mock --mock-seed 1` and check that `q` and Ctrl-C restore the terminal.

## Real hardware

- **The owner's workstation runs WSL2** with an NVIDIA GPU. NVML there does list CUDA processes started inside WSL, but per-process memory is always unavailable (shown as `-`, with no per-process Prometheus series). NVML's WSL2 driver path also adds about 26 MB of RSS. Don't treat either as a vramble bug.
- **Generating GPU load:** a small CUDA kernel loop compiled with `nvcc` works. Avoid anything that installs system packages without asking.
- **Things that need the owner:** `sudo` (for example installing the systemd unit), production-like changes on the host, and anything touching their other services. A `vramble` systemd service may already be running on port 9393, and other local stacks may hold common ports such as 9090. Use ephemeral or unusual ports for test servers and containers, and clean up what you start.
- **Record results:** after checking something on real hardware, add a dated entry under "Results" in `docs/hardware-check.md`.

## Handoff

When finishing a task, summarize the files changed, the checks you actually ran and their results, any new entries in `docs/decisions.md`, and anything that still needs real-hardware or owner verification.
