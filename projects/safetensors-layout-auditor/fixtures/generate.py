#!/usr/bin/env python3
"""Create small synthetic safetensors-like files for auditor smoke checks."""
import json
import struct
from pathlib import Path

OUT = Path(__file__).parent / "generated"


def write(name, header, payload=b"\0" * 8):
    raw = header if isinstance(header, bytes) else json.dumps(header, separators=(",", ":")).encode()
    (OUT / name).write_bytes(struct.pack("<Q", len(raw)) + raw + payload)


OUT.mkdir(exist_ok=True)
write("valid.safetensors", {"weight": {"dtype": "F32", "shape": [2], "data_offsets": [0, 8]}})
write("overlap.safetensors", {
    "a": {"dtype": "F32", "shape": [2], "data_offsets": [0, 8]},
    "b": {"dtype": "F32", "shape": [2], "data_offsets": [0, 8]},
})
write("gap.safetensors", {"weight": {"dtype": "F32", "shape": [1], "data_offsets": [0, 4]}}, b"\0" * 8)
write("bad-length.safetensors", {"weight": {"dtype": "F32", "shape": [3], "data_offsets": [0, 8]}})
write("truncated-payload.safetensors", {"weight": {"dtype": "F32", "shape": [2], "data_offsets": [0, 8]}}, b"\0" * 4)
write("overflow.safetensors", {"weight": {"dtype": "F64", "shape": [2**64 - 1, 2], "data_offsets": [0, 8]}})
(OUT / "truncated.safetensors").write_bytes(struct.pack("<Q", 64) + b"{}")
write("oversized-header.safetensors", b"{" + b" " * 2048 + b"}")
write("invalid-json.safetensors", b"{broken", b"")
write("duplicate-name.safetensors", b'{"weight":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"weight":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}', b"\0" * 2)
print(f"wrote fixtures to {OUT}")
