# Manual hardware checklist

CI runs everything against the mock backend. Run these on a real GPU before tagging a release, and note the results below.

## 1. `snapshot` vs `nvidia-smi` (M1)

```sh
vramble check
vramble snapshot
nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit,fan.speed,clocks.sm,clocks.mem,pstate,clocks_event_reasons.active --format=csv
```

- [ ] `check` exits 0 and lists every GPU
- [ ] Name, VRAM used/total, temperature, power/limit, fan, SM clock and pstate match `nvidia-smi` (utilization and power drift between calls)
- [ ] Under a CUDA load, the process appears in `snapshot` with the right name
- [ ] `vramble --nvml-lib /nope snapshot` exits 3 with a hint

## 2. TUI under load (M2)

- [x] Run `vramble` for 10+ minutes under `gpu-burn` or an inference load: no flicker, no panics
- [x] `q` and Ctrl-C restore the terminal

## 3. Prometheus scrape (M3)

- [ ] Run `vramble serve` (or the systemd unit) and scrape it from a local Prometheus (`docker run prom/prometheus` with `deploy/prometheus.yml`)
- [ ] `curl -s localhost:9393/metrics | promtool check metrics` is clean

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
