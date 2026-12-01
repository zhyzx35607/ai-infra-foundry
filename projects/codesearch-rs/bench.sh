#!/usr/bin/env bash
set -euo pipefail
root="${1:-fixtures}"
index="$(mktemp -d)"
trap 'rm -rf "$index"' EXIT
cp -a "$root"/. "$index"/
bin="$(cd "$(dirname "$0")" && pwd)/target/release/codesearch-rs"
start=$(date +%s%N)
"$bin" index "$index"
end=$(date +%s%N)
printf 'index_seconds=%.3f\n' "$((end-start))e-9"
for i in $(seq 1 100); do
  start=$(date +%s%N)
  "$bin" query 'sym:Lookup trigram' "$index" >/dev/null
  echo "$(( $(date +%s%N) - start ))"
done | sort -n | awk 'NR==100 {printf "query_p99_ms=%.3f\n", $1/1000000}'
