#!/bin/sh
set -eu
for mode in basic renyi; do
  for n in 10 100 1000 10000; do
    /usr/bin/time -f "$mode releases=$n seconds=%e" cargo run --quiet --offline --manifest-path "$(dirname "$0")/../Cargo.toml" -- "$(dirname "$0")/../fixtures/workload.json" "$mode" >/dev/null
  done
done
