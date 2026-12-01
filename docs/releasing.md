# Releasing vramble

A release is an annotated `vX.Y.Z` tag on `main`. Pushing the tag runs [`.github/workflows/release.yml`](../.github/workflows/release.yml), which builds Linux tarballs and publishes a GitHub release whose notes come from [`CHANGELOG.md`](../CHANGELOG.md).

## Versioning

vramble follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html). While it is `0.x`:

- **Minor** (`0.3.0`): new features, or any breaking change to the public API.
- **Patch** (`0.2.1`): bug fixes, packaging, docs, and dependency updates with no user-visible change.

The public API is everything a user's setup depends on:

- Prometheus metric and label names (renaming or removing one breaks dashboards)
- the `snapshot --json` and `query --json` shapes
- exit codes (0, 1, 2, 3)
- CLI flags, config keys and `VRAMBLE_*` environment variables
- the alert placeholders, `VRAMBLE_ALERT_*` variables and webhook JSON body
- the SQLite schema (`SCHEMA_VERSION` in `src/sinks/recorder.rs`)

Call out every breaking change in the changelog under a **Changed** or **Removed** heading, and say what users need to do.

## Keeping the changelog

Add an entry under `## [Unreleased]` in `CHANGELOG.md` with every user-visible change, using the [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) headings: Added, Changed, Deprecated, Removed, Fixed and Security. Internal refactors, tests and CI changes don't need an entry unless they change what users get.

## Cutting a release

1. **Start from a green `main`.** Pull, and check that CI passed on the commit you'll release.

2. **Check it on real hardware** if the release touches the backend, dashboard, exporter, recorder or alerts. Work through [`hardware-check.md`](hardware-check.md) and add a dated entry under "Results". CI has no GPU, so this is the only check against real NVML.

3. **Update the changelog.** Rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD`, add a fresh empty `## [Unreleased]` above it, and update the compare links at the bottom of the file. Check the notes the workflow will publish:

   ```sh
   scripts/release-notes.sh X.Y.Z
   ```

4. **Bump the version** in `Cargo.toml`, then build so `Cargo.lock` picks it up:

   ```sh
   cargo build
   cargo run -- --version    # vramble X.Y.Z
   ```

5. **Run the full validation set** from `AGENTS.md` (fmt, clippy, tests, `cargo deny check`, and the MSRV test).

6. **Commit** the changelog, `Cargo.toml` and `Cargo.lock` together:

   ```sh
   git commit -am "chore(release): vX.Y.Z"
   ```

7. **Optional dry run.** Push `main`, then run the Release workflow by hand (Actions → Release → Run workflow, or `gh workflow run release.yml`). It runs the same checks and builds both tarballs as workflow artifacts, without publishing anything. Do this whenever the workflow itself has changed.

8. **Tag and push.** Use an annotated tag with a one-line summary, as the earlier tags do:

   ```sh
   git push origin main
   git tag -a vX.Y.Z -m "vX.Y.Z: <one-line summary>"
   git push origin vX.Y.Z
   ```

   Pushing a commit that changes `.github/workflows/` needs git over SSH, or a token with the `workflow` scope.

9. **Verify the release.** When the workflow finishes, the release page should list four files: a tarball and a `.sha256` for each of x86_64 and aarch64. Download one and check it:

   ```sh
   gh release download vX.Y.Z -p '*x86_64*'
   sha256sum -c vramble-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz.sha256
   tar xzf vramble-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz
   vramble-X.Y.Z-x86_64-unknown-linux-gnu/vramble --version
   vramble-X.Y.Z-x86_64-unknown-linux-gnu/vramble check
   ```

## What the workflow does

| Job | Runs on | What it does |
| --- | --- | --- |
| `check-version` | tag push and manual runs | On a tag push, fails unless the tag equals the `Cargo.toml` version. Always fails if `CHANGELOG.md` has no section for that version. |
| `build` | tag push and manual runs | On `ubuntu-22.04` (glibc 2.35), runs `cargo test --locked` for x86_64, then builds and packages `vramble-X.Y.Z-<target>.tar.gz` with a `.sha256` for x86_64 and aarch64. aarch64 is cross-compiled. |
| `release` | tag push only | Publishes the GitHub release titled `vramble vX.Y.Z`, with the changelog section as its notes and the four files attached. |

Each tarball holds the `vramble` binary, `README.md`, both license files and `deploy/`. NVML is loaded from the driver at runtime and is never bundled.

## When a release goes wrong

- **The workflow failed before publishing** (wrong version, missing changelog section, build error): nothing is public yet. Delete the tag, fix the problem on `main`, and tag again:

  ```sh
  git tag -d vX.Y.Z
  git push origin :refs/tags/vX.Y.Z
  ```

- **A published release is broken:** don't move or reuse its tag, because someone may already have downloaded it. Fix it on `main` and release the next patch version. If the broken build is dangerous to run, mark the GitHub release as a pre-release or delete its files, and say why in the next release's notes.

## History

`v0.1.0` and `v0.2.0` were tagged before the release workflow existed, so they are tags without GitHub releases or binaries. Both builds report `0.1.0` from `--version`. `v0.2.1` is the first release with prebuilt tarballs.
