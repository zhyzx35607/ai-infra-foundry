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
cargo run --quiet --manifest-path "$crate_dir/Cargo.toml" --release -- "$work/input.jsonl" --seed 123 --memory-limit-bytes 64000000 > "$work/first"
cargo run --quiet --manifest-path "$crate_dir/Cargo.toml" --release -- "$work/input.jsonl" --seed 123 --memory-limit-bytes 64000000 > "$work/second"
cmp "$work/first" "$work/second"
head -n 5 "$work/first"
