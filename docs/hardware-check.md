# Manual hardware checklist

CI runs everything against the mock backend. Run these on a real GPU before tagging a release that touches the backend, dashboard, exporter, recorder or alerts (see [releasing.md](releasing.md)), and note the results below.

## 1. `snapshot` vs `nvidia-smi` (M1)

```sh
vramble check
vramble snapshot
nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit,fan.speed,clocks.sm,clocks.mem,pstate,clocks_event_reasons.active --format=csv
```

- [x] `check` exits 0 and lists every GPU
- [x] Name, VRAM used/total, temperature, power/limit, fan, SM clock and pstate match `nvidia-smi` (utilization and power drift between calls)
- [x] Under a CUDA load, the process appears in `snapshot` with the right name
- [x] `vramble --nvml-lib /nope snapshot` exits 3 with a hint

## 2. TUI under load (M2)

- [x] Run `vramble` for 10+ minutes under `gpu-burn` or an inference load: no flicker, no panics
- [x] `q` and Ctrl-C restore the terminal

## 3. Prometheus scrape (M3)

- [x] Run `vramble serve` (or the systemd unit) and scrape it from a local Prometheus (`docker run prom/prometheus` with `deploy/prometheus.yml`)
- [x] `curl -s localhost:9393/metrics | promtool check metrics` is clean
- [x] Install `deploy/vramble.service` as a system unit; `systemctl status vramble` is active and `curl localhost:9393/healthz` returns `ok`

---

## Results

### 2026-11-22: desktop workstation, WSL2 (M1)

GPU: NVIDIA GeForce RTX 5060 Ti (8 GiB), driver 610.74, CUDA 13.3, kernel 6.6.87.2-microsoft-standard-WSL2.

- `check`: OK. Every field is available except ECC (not supported on this card).
- Idle `snapshot` matched `nvidia-smi` exactly: 1% util, 3337 MiB / 8151 MiB (shown as 3.3 / 8.0 GiB), 43°C, 16 / 180 W, fan 0%, SM 337 MHz, P0, no throttling.
- Under a CUDA load (custom `nvcc` kernel loop): 99% util, 119 / 180 W, 61°C, SM 2797 MHz, fan 31%. The process was listed as PID 3024732 `burn`, type C, with memory `-`. NVML/WDDM reports per-process memory as N/A on WSL2, and `nvidia-smi` showed the same PID as `[Not Found]` / `[N/A]`.
- Missing library: exits 3 with "NVML not found: install the NVIDIA driver … or run with --backend mock".

### 2026-11-22: desktop workstation, WSL2 (M2)

Same machine. Release build, `vramble` in a 120×40 tmux pane, run for 11 minutes while a CUDA kernel loop ran back to back.

- First frame with GPU data drew **119 ms** after launch.
- Under load the screen showed 99% util, 117 / 180 W, 63°C and fan 33%. The `burn` process appeared in the process table, with a new PID each time the loop restarted it.
- RSS was **31.2 MB, flat from minute 1 to minute 11** (no growth). CPU averaged under 0.1%.
- No panics. `q` exited with status 0 and the terminal was restored. Ctrl-C (checked separately with the mock backend) also exited 0 cleanly.
- Flicker can't be judged from a tmux capture. ratatui only redraws changed cells and the app draws only on a new sample or a key press, but give it a look yourself.

### 2026-11-22: desktop workstation, WSL2 (M3)

- `vramble serve` on the RTX 5060 Ti: `/healthz` returned `ok`, and `curl /metrics | promtool check metrics` (promtool 3.16.0) was clean. All values matched the GPU (31°C, 4.3 / 180 W, P8, SM 225 MHz).
- Prometheus 3.16.0 in Docker (Docker Desktop, target `host.docker.internal:9393`): target `up`, no scrape errors, 23 `vramble_*` series, scrape duration 3.8 ms, and `vramble_temperature_celsius` queryable.
- Idle cost at a 5 s interval with a scrape every 15 s: **0.008% CPU** (1 tick in 128 s). RSS was **30.4–30.9 MB**, flat over 5 minutes. About 26 MB of that is the WSL2 NVML driver; the same binary on the mock backend uses 4.5 MB. See [decisions.md](decisions.md).
- systemd: `systemd-analyze verify` is clean apart from the binary not being installed yet. Run as a transient **user** unit with the unit's seccomp, W^X, filesystem and namespace restrictions, it sampled the GPU and stopped cleanly on SIGTERM. The system-level install with `DynamicUser` needed sudo, so the owner ran it (next bullet).
- System unit installed by the owner with the commands from `deploy/vramble.service`: `active (running)`, `/healthz` returned `ok`, 0 restarts. Running as the dynamic user `vramble` with the full sandbox, it read the GPU (33°C, 13.1 W), reported `vramble_scrape_errors_total 0` and passed `promtool check metrics`. The cgroup reported 28.8 MB of memory.

### 2026-11-22: desktop workstation, WSL2 (M4)

- `vramble record --interval 1s` with two alert rules (`util_gpu_pct > 90 for 5s`, one with a `command` action and one with `log`). The run was 10 s idle, then about 37 s of CUDA load, then 25 s idle, then SIGTERM.
  - Both rules fired **once**, 9 s after the load started (about 3 s of CUDA start-up plus the 5 s `for`). Both resolved **once**, 6 s after the load stopped (the 5 s `for` plus one tick). No repeats in between.
  - `record` exited 0 on SIGTERM. The WAL was folded back on close, leaving one 20 KB `v.db` for 70 samples.
- `vramble query --since 10m` reported 70 samples: util 0/56/100/100%, VRAM 6.2–7.3 GiB, temp 38–60°C, power 17–120 W. It listed `ollama` and the `burn` runs, with peak memory `-` because WSL2 has no per-process memory. `--json` returned the same data.
- Database size: about 0.3 KB per sample on this single-GPU box. The synthetic 24 h test (2 GPUs, 3 processes, 5 s) comes to 3.9 MB, against the 50 MB target.

### 2026-12-01: desktop workstation, WSL2 (v0.2.1)

Release check for v0.2.1. No code changed since v0.2.0, only the version, packaging and docs, so this was a smoke test of the release build rather than the full checklist.

- `vramble --version` printed `vramble 0.2.1`.
- `check` exited 0: driver 610.74, CUDA 13.3, RTX 5060 Ti, every field available except ECC.
- Idle `snapshot` matched `nvidia-smi`: 1.8 / 8.0 GiB (1855 / 8151 MiB), 39°C, 13 / 180 W, P3.
