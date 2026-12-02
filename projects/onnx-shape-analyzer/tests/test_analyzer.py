import struct
from pathlib import Path

import pytest

from onnx_shape_analyzer.analyzer import analyze
from onnx_shape_analyzer.cli import main
from onnx_shape_analyzer.protobuf import MAX_MODEL_BYTES, ProtobufError, parse_model


def varint(value):
    result = bytearray()
    while value > 127:
        result.append((value & 127) | 128)
        value >>= 7
    result.append(value)
    return bytes(result)


def field(number, wire, payload):
    tag = varint(number * 8 + wire)
    return tag + (varint(len(payload)) + payload if wire == 2 else payload)


def text(number, value):
    return field(number, 2, value.encode())


def dimension(value):
    return field(1, 0, varint(value)) if isinstance(value, int) else field(2, 2, value.encode())


def value_info(name, dims, dtype=1):
    shape = b"".join(field(1, 2, dimension(dim)) for dim in dims)
    tensor_type = field(1, 0, varint(dtype)) + field(2, 2, shape)
    return text(1, name) + field(2, 2, field(1, 2, tensor_type))


def node(op, inputs, outputs, attrs=b"", name=""):
    content = b"".join(text(1, item) for item in inputs)
    content += b"".join(text(2, item) for item in outputs)
    content += text(3, name) + text(4, op) + attrs
    return field(1, 2, content)


def model(nodes, infos, initializers=b""):
    graph = b"".join(nodes) + initializers + b"".join(field(11, 2, item) for item in infos)
    return field(7, 2, graph)


def initializer(name, dims, values, dtype=7):
    raw = struct.pack("<" + "q" * len(values), *values)
    item = b"".join(field(1, 0, varint(d)) for d in dims)
    item += field(2, 0, varint(dtype)) + text(8, name) + field(9, 2, raw)
    return field(5, 2, item)


def test_valid_matrix_reshape_and_deterministic_cli(tmp_path, capsys):
    fixture = tmp_path / "valid.onnx"
    fixture.write_bytes(model(
        [node("MatMul", ["x", "w"], ["product"], name="matmul"),
         node("Reshape", ["product", "target"], ["y"], name="reshape")],
        [value_info("x", [2, 3]), value_info("w", [3, 4]), value_info("product", [2, 4])],
        initializer("target", [2], [4, 2])))
    parsed = parse_model(fixture.read_bytes())
    report = analyze(parsed)
    assert report["tensors"]["y"]["shape"] == [4, 2]
    assert report["peak_known_intermediate_bytes"] == 32
    assert main([str(fixture)]) == 0
    first = capsys.readouterr().out
    assert main([str(fixture)]) == 0
    assert capsys.readouterr().out == first


def test_conflict_symbolic_and_unsupported_are_distinguished():
    parsed = parse_model(model(
        [node("MatMul", ["a", "b"], ["bad"], name="bad-mm"),
         node("Mystery", ["bad"], ["unknown"], name="mystery")],
        [value_info("a", ["batch", 3]), value_info("b", [4, 2]), value_info("bad", [1, 2])]))
    report = analyze(parsed)
    assert any(d["kind"] == "invalid_shape" and d["node"] == "bad-mm" for d in report["diagnostics"])
    assert any(d["kind"] == "unsupported" and d["node"] == "mystery" for d in report["diagnostics"])
    assert "batch" in report["tensors"]["a"]["shape"]


def test_malformed_and_oversized_inputs_are_bounded():
    with pytest.raises(ProtobufError):
        parse_model(b"\x0a\x80")
    with pytest.raises(ProtobufError, match="byte limit"):
        parse_model(b" " * (MAX_MODEL_BYTES + 1))


def test_checked_in_fixtures(tmp_path):
    fixture_dir = Path(__file__).parent / "fixtures"
    for path in sorted(fixture_dir.glob("*.onnx")):
        if path.stem in {"malformed", "oversized"}:
            continue
        report = analyze(parse_model(path.read_bytes()))
        if path.stem == "conflicting":
            assert any(d["kind"] == "invalid_shape" for d in report["diagnostics"])
        elif path.stem == "symbolic":
            assert report["tensors"]["result"]["shape"] == ["batch", 6]
    for stem in ("malformed", "oversized"):
        assert main([str(fixture_dir / f"{stem}.onnx")]) == 2
