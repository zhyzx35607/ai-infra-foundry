#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
run() {
  cargo run --quiet -- compare fixtures/baseline.json --candidate "$1"
}
cargo run --quiet -- compare fixtures/baseline.json --candidate fixtures/compatible.json --allow-breaking > "$tmp/compatible.json"
cargo run --quiet -- compare fixtures/baseline.json --candidate fixtures/compatible.json --allow-breaking > "$tmp/compatible-again.json"
cmp "$tmp/compatible.json" "$tmp/compatible-again.json"
if run fixtures/field-number-reuse.json > "$tmp/reuse.json"; then exit 1; else test "$?" -eq 1; fi
if run fixtures/field-number-reuse.json > "$tmp/reuse-again.json"; then exit 1; else test "$?" -eq 1; fi
cmp "$tmp/reuse.json" "$tmp/reuse-again.json"
if run fixtures/wire-type-change.json > "$tmp/wire.json"; then exit 1; else test "$?" -eq 1; fi
if run fixtures/wire-type-change.json > "$tmp/wire-again.json"; then exit 1; else test "$?" -eq 1; fi
cmp "$tmp/wire.json" "$tmp/wire-again.json"
if run fixtures/enum-evolution.json > "$tmp/enum.json"; then exit 1; else test "$?" -eq 1; fi
if run fixtures/enum-evolution.json > "$tmp/enum-again.json"; then exit 1; else test "$?" -eq 1; fi
cmp "$tmp/enum.json" "$tmp/enum-again.json"
python3 - "$tmp" <<'PY'
import json
import pathlib
import sys

root = pathlib.Path(sys.argv[1])
def result(name):
    return json.loads((root / name).read_text())

compatible = result("compatible.json")
assert compatible["old_to_new"]["status"] == "compatible"
reuse = result("reuse.json")
assert any(f["code"] == "field_number_reused" and f["path"] == "message.example.v1.Record.field.2" for f in reuse["old_to_new"]["findings"])
wire = result("wire.json")
assert any(f["code"] == "wire_type_changed" and f["path"] == "message.example.v1.Record.field.1" for f in wire["old_to_new"]["findings"])
enum = result("enum.json")
assert enum["old_to_new"]["status"] == "compatible"
assert enum["new_to_old"]["status"] == "breaking"
PY
python3 - "$tmp" <<'PY'
import pathlib, sys
root = pathlib.Path(sys.argv[1])
(root / "wire.bin").write_bytes(bytes([8, 1, 16, 2, 24, 3]))
(root / "truncated.bin").write_bytes(bytes([10, 3, 1]))
PY
cargo run --quiet -- audit fixtures/baseline.json --message example.v1.Record --input "$tmp/wire.bin" > "$tmp/audit.json"
if cargo run --quiet -- --input "$tmp/truncated.bin" > "$tmp/truncated.json"; then exit 1; else test "$?" -eq 1; fi
python3 - "$tmp" <<'PY'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
audit = json.loads((root / "audit.json").read_text())
assert audit["fields"][0]["occurrences"] == 1
assert audit["unknown_field_occurrences"] == 1
assert {f["code"] for f in audit["findings"]} == {"wire_type_mismatch", "unknown_field"}
assert json.loads((root / "truncated.json").read_text())["error"]["kind"] == "truncated_length_delimited"
PY
