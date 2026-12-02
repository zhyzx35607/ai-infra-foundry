"""Bounded decoder for the ONNX protobuf fields used by this analyzer."""

from __future__ import annotations

import struct
from dataclasses import dataclass

MAX_MODEL_BYTES = 16 * 1024 * 1024
MAX_REPEATED = 100_000
MAX_DEPTH = 32


class ProtobufError(ValueError):
    """Malformed or out-of-bounds protobuf input."""


@dataclass(frozen=True)
class Field:
    number: int
    wire: int
    value: int | bytes


def fields(data: bytes, depth: int = 0):
    if depth > MAX_DEPTH:
        raise ProtobufError("protobuf nesting limit exceeded")
    pos = 0
    count = 0

    def varint() -> int:
        nonlocal pos
        value = 0
        for shift in range(0, 70, 7):
            if pos >= len(data):
                raise ProtobufError("truncated varint")
            byte = data[pos]
            pos += 1
            value |= (byte & 0x7F) << shift
            if byte < 0x80:
                return value
        raise ProtobufError("varint exceeds 64 bits")

    while pos < len(data):
        count += 1
        if count > MAX_REPEATED:
            raise ProtobufError("protobuf field limit exceeded")
        tag = varint()
        number, wire = tag >> 3, tag & 7
        if number == 0:
            raise ProtobufError("invalid protobuf field number")
        if wire == 0:
            value: int | bytes = varint()
        elif wire == 1:
            if pos + 8 > len(data):
                raise ProtobufError("truncated fixed64")
            value = data[pos : pos + 8]
            pos += 8
        elif wire == 2:
            length = varint()
            if length > len(data) - pos:
                raise ProtobufError("truncated length-delimited field")
            value = data[pos : pos + length]
            pos += length
        elif wire == 5:
            if pos + 4 > len(data):
                raise ProtobufError("truncated fixed32")
            value = data[pos : pos + 4]
            pos += 4
        else:
            raise ProtobufError(f"unsupported protobuf wire type {wire}")
        yield Field(number, wire, value)


def _messages(data: bytes, number: int) -> list[bytes]:
    return [f.value for f in fields(data) if f.number == number and f.wire == 2 and isinstance(f.value, bytes)]


def _text(data: bytes, number: int, default: str = "") -> str:
    for field in fields(data):
        if field.number == number and field.wire == 2 and isinstance(field.value, bytes):
            try:
                return field.value.decode("utf-8")
            except UnicodeDecodeError as exc:
                raise ProtobufError("invalid UTF-8 protobuf string") from exc
    return default


def _ints(data: bytes, number: int) -> list[int]:
    result = []
    for field in fields(data):
        if field.number != number:
            continue
        if field.wire == 0 and isinstance(field.value, int):
            result.append(field.value)
        elif field.wire == 2 and isinstance(field.value, bytes):
            result.extend(f.value for f in fields(field.value) if f.wire == 0 and isinstance(f.value, int))
    return result


def _dim(data: bytes) -> int | str | None:
    for field in fields(data):
        if field.number == 1 and field.wire == 0 and isinstance(field.value, int):
            return field.value
        if field.number == 2 and field.wire == 2 and isinstance(field.value, bytes):
            return _text(data, 2)
    return None


def _tensor_type(data: bytes) -> tuple[list[int | str | None], int | None]:
    tensor_type = data
    elem_type = next((f.value for f in fields(tensor_type) if f.number == 1 and isinstance(f.value, int)), None)
    shape = next(iter(_messages(tensor_type, 2)), b"")
    dims = [_dim(d) for d in _messages(shape, 1)]
    return dims, elem_type


def _value_info(data: bytes) -> tuple[str, list[int | str | None], int | None]:
    name = _text(data, 1)
    type_data = next(iter(_messages(data, 2)), b"")
    type_data = next(iter(_messages(type_data, 1)), b"")
    shape, elem = _tensor_type(type_data)
    return name, shape, elem


def _attribute(data: bytes):
    name = _text(data, 1)
    ints = _ints(data, 8)
    for f in fields(data):
        if f.number == 2 and f.wire == 0 and isinstance(f.value, int):
            return name, f.value
        if f.number == 3 and f.wire == 5 and isinstance(f.value, bytes):
            return name, struct.unpack("<f", f.value)[0]
    if ints:
        return name, ints
    for f in fields(data):
        if f.number == 4 and f.wire == 2 and isinstance(f.value, bytes):
            return name, f.value.decode("utf-8", errors="replace")
    return name, None


def _node(data: bytes) -> dict:
    attrs = dict(_attribute(a) for a in _messages(data, 5))
    return {
        "inputs": [_text_item(v) for v in _messages(data, 1)],
        "outputs": [_text_item(v) for v in _messages(data, 2)],
        "name": _text(data, 3),
        "op_type": _text(data, 4),
        "attributes": attrs,
    }


def _text_item(data: bytes) -> str:
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ProtobufError("invalid UTF-8 protobuf string") from exc


def parse_model(data: bytes) -> dict:
    if len(data) > MAX_MODEL_BYTES:
        raise ProtobufError(f"model exceeds {MAX_MODEL_BYTES} byte limit")
    graph = next(iter(_messages(data, 7)), None)
    if graph is None:
        raise ProtobufError("model has no graph")
    nodes = [_node(n) for n in _messages(graph, 1)]
    infos = [_value_info(v) for v in _messages(graph, 11) + _messages(graph, 12) + _messages(graph, 13)]
    initializers = []
    initializers_raw = []
    for init in _messages(graph, 5):
        dims = _ints(init, 1)
        data_type = next((f.value for f in fields(init) if f.number == 2 and isinstance(f.value, int)), None)
        tensor_name = _text(init, 8)
        initializers.append((tensor_name, dims, data_type))
        raw = next(iter(_messages(init, 9)), b"")
        raw_data = next((f.value for f in fields(init) if f.number == 9 and f.wire == 2 and isinstance(f.value, bytes)), b"")
        typed = _ints(init, 7)
        if data_type == 7 and raw_data:
            if len(raw_data) % 8:
                raise ProtobufError("malformed int64 initializer raw data")
            typed = list(struct.unpack("<" + "q" * (len(raw_data) // 8), raw_data))
        elif data_type == 7 and raw:
            typed = _ints(raw, 1)
        initializers_raw.append((tensor_name, typed))
    return {"nodes": nodes, "value_info": infos, "initializers": initializers,
            "initializers_raw": initializers_raw}
