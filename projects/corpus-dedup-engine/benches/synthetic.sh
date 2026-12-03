#!/bin/sh
set -eu
crate_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
python3 - "$work/input.jsonl" <<'PY'
import json, sys
with open(sys.argv[1], "w", encoding="utf-8") as f:
    for i in range(3000):
        base = i // 3
        text = f"document{base} topic{base} phrase{base} context{base}"
        if i % 3 == 2:
            text += " tail"
        f.write(json.dumps({"text": text}) + "\n")
PY
cargo run --quiet --manifest-path "$crate_dir/Cargo.toml" --release -- "$work/input.jsonl" --threshold 0.65 --hashes 64 --bands 32 --seed 123 --memory-limit-bytes 256000000 > "$work/first"
cargo run --quiet --manifest-path "$crate_dir/Cargo.toml" --release -- "$work/input.jsonl" --threshold 0.65 --hashes 64 --bands 32 --seed 123 --memory-limit-bytes 256000000 > "$work/second"
cmp "$work/first" "$work/second"
grep -qx 'input_records=3000' "$work/first"
grep -qx 'unique_records=2000' "$work/first"
grep -qx 'duplicate_records=1000' "$work/first"
grep -Eq '^peak_buffered_bytes=[0-9]+$' "$work/first"
python3 - "$work/first" <<'PY'
import sys
with open(sys.argv[1], encoding="utf-8") as f:
    peak = int(next(line.split("=", 1)[1] for line in f if line.startswith("peak_buffered_bytes=")))
assert peak <= 256_000_000, f"reported memory exceeded configured limit: {peak}"
PY
python3 - "$work/first" <<'PY'
import re, sys
with open(sys.argv[1], encoding="utf-8") as f:
    lines = [line.rstrip("\n") for line in f if line.startswith("cluster ")]
assert len(lines) == 1000, f"expected 1000 stable clusters, got {len(lines)}"
for line in lines:
    members = re.search(r"members=\[([^]]*)\]", line)
    assert members and len(members.group(1).split(", ")) == 3, f"near match missing: {line}"
    assert "exact: true" in line and "exact: false" in line, f"match evidence missing: {line}"
PY
if cargo run --quiet --manifest-path "$crate_dir/Cargo.toml" --release -- "$work/input.jsonl" --seed 123 --max-record-bytes 1024 --memory-limit-bytes 4096 > /dev/null 2>&1; then
    echo 'expected the configured memory limit to reject the synthetic corpus' >&2
    exit 1
fi
sed -n '1,5p' "$work/first"
