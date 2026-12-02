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
        suffix = " tail" if i % 3 else ""
        f.write(json.dumps({"text": f"document{base} topic{base} phrase{base} context{base}{suffix}"}) + "\n")
PY
cargo run --quiet --manifest-path "$crate_dir/Cargo.toml" --release -- "$work/input.jsonl" --seed 123 --memory-limit-bytes 256000000 > "$work/first"
cargo run --quiet --manifest-path "$crate_dir/Cargo.toml" --release -- "$work/input.jsonl" --seed 123 --memory-limit-bytes 256000000 > "$work/second"
cmp "$work/first" "$work/second"
grep -qx 'input_records=3000' "$work/first"
grep -qx 'unique_records=1000' "$work/first"
grep -qx 'duplicate_records=2000' "$work/first"
grep -Eq '^peak_buffered_bytes=[0-9]+$' "$work/first"
if cargo run --quiet --manifest-path "$crate_dir/Cargo.toml" --release -- "$work/input.jsonl" --seed 123 --memory-limit-bytes 1024 > /dev/null 2>&1; then
    echo 'expected the configured memory limit to reject the synthetic corpus' >&2
    exit 1
fi
head -n 5 "$work/first"
