"""Create tiny deterministic protobuf fixtures without requiring ONNX Python."""
from pathlib import Path

ROOT = Path(__file__).parent


def varint(value):
    out = bytearray()
    while value > 127:
        out.append((value & 127) | 128)
        value >>= 7
    out.append(value)
    return bytes(out)


def field(number, value):
    return varint((number << 3) | 2) + varint(len(value)) + value


def string(number, value):
    return field(number, value.encode())


def node(inputs, output, name):
    body = b"".join(string(1, x) for x in inputs)
    body += string(2, output) + string(3, name) + string(4, "Add")
    return field(1, body)


def value_info(name):
    return field(11, string(1, name))


def model(nodes, inputs=()):
    return field(7, b"".join(nodes) + b"".join(value_info(x) for x in inputs))


(ROOT / "valid.onnx").write_bytes(model([node(["x"], "a", "first"), node(["x"], "b", "parallel"), node(["a", "b"], "y", "join")], ["x"]))
(ROOT / "cyclic.onnx").write_bytes(model([node(["b"], "a", "left"), node(["a"], "b", "right")]))
(ROOT / "unresolved.onnx").write_bytes(model([node(["missing"], "out", "unresolved")]))
