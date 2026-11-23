#!/usr/bin/env bash
# Regenerate docs/tui.gif: drive the dashboard against the mock backend in a
# detached tmux session, record it with asciinema, and render it with agg.
#
# Needs tmux, asciinema 3 (`cargo install --locked asciinema`) and agg
# (`cargo install --locked --git https://github.com/asciinema/agg --tag v1.9.0`).
set -euo pipefail

cd "$(dirname "$0")/.."
out="${1:-docs/tui.gif}"
work="$(mktemp -d)"
session="vramble-rec-$$"
trap 'tmux kill-session -t "$session" 2>/dev/null || true; rm -rf "$work"' EXIT

cargo build --release --locked
cmd="target/release/vramble --backend mock --mock-seed 1 tui --interval 500ms"
tmux new-session -d -s "$session" -x 120 -y 20 \
  "asciinema rec --overwrite -i 1 -c '$cmd' '$work/tui.cast'; sleep 5"

key() { tmux send-keys -t "$session" "$1"; sleep "$2"; }
sleep 8                       # let the sparklines fill
key Down 0.7; key Down 2      # select a process
key s 2.5                     # sort by pid
key g 2.5; key g 2.5; key g 2 # cycle the GPU filter back to all
key '?' 3; key '?' 1.5        # show and hide help
key q 2

agg --font-family "DejaVu Sans Mono" --font-size 14 --theme monokai \
  --last-frame-duration 1 "$work/tui.cast" "$out"
echo "wrote $out"
