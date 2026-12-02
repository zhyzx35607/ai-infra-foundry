import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "fixtures"
ROOT.mkdir(exist_ok=True)

def write(name, header, payload=b""):
    raw = header.encode()
    (ROOT / name).write_bytes(len(raw).to_bytes(8, "little") + raw + payload)

write("valid.safetensors", '{"weight":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}', bytes(8))
(ROOT / "truncated.safetensors").write_bytes(b"\x08\x00\x00")
write("oversized.safetensors", '{"x":{}}')
write("overflow-shaped.safetensors", '{"x":{"dtype":"U64","shape":[18446744073709551615,2],"data_offsets":[0,0]}}')
write("overlapping-offsets.safetensors", '{"a":{"dtype":"U8","shape":[2],"data_offsets":[0,2]},"b":{"dtype":"U8","shape":[2],"data_offsets":[1,3]}}', bytes(3))
write("duplicate-name.safetensors", '{"x":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"x":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}', bytes(2))
