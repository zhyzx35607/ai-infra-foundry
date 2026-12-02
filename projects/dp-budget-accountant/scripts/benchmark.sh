#!/bin/sh
set -eu
base=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT HUP INT TERM
for count in 10 100 1000 10000; do
  python3 "$base/scripts/generate_workload.py" "$count" > "$tmp"
  for mode in basic renyi; do
    /usr/bin/time -f "$mode releases=$count seconds=%e" \
      cargo run --quiet --offline --manifest-path "$base/Cargo.toml" -- "$tmp" "$mode" >/dev/null
  done
done
