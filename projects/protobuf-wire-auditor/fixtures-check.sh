#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
run() {
  cargo run --quiet -- compare fixtures/baseline.json --candidate "$1"
}
run fixtures/compatible.json > "$tmp/compatible.json"
run fixtures/compatible.json > "$tmp/compatible-again.json"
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
