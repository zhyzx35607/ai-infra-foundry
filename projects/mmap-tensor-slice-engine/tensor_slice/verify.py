"""Seeded scalar-oracle verification for the mmap tensor slice engine."""

from __future__ import annotations

import argparse
import itertools
import json
import math
import random
import struct
import tempfile
from pathlib import Path
from typing import Any

from .format import DTYPES
from .ops import iter_cast_chunks, reduce_slice
from .plan import iter_slice_chunks, plan_slice
from .reader import MappedSafetensors
from .synthetic import generate_checkpoint


def _coordinates(bounds: tuple[tuple[int, int], ...]):
    return itertools.product(*(range(start, stop) for start, stop in bounds))


def _linear_index(shape: tuple[int, ...], coordinates: tuple[int, ...]) -> int:
    offset = 0
    for dimension, coordinate in zip(shape, coordinates):
        offset = offset * dimension + coordinate
    return offset


def _selected_values(
    shape: tuple[int, ...], values: tuple[Any, ...], bounds: tuple[tuple[int, int], ...]
) -> list[Any]:
    if not shape:
        return list(values)
    return [values[_linear_index(shape, point)] for point in _coordinates(bounds)]


def _pack_scalar(dtype: str, value: Any) -> bytes:
    return struct.pack("<" + DTYPES[dtype].struct_code, value)


def _unpack_chunks(dtype: str, chunks: list[bytes]) -> list[Any]:
    scalar = struct.Struct("<" + DTYPES[dtype].struct_code)
    return [
        scalar.unpack_from(chunk, offset)[0]
        for chunk in chunks
        for offset in range(0, len(chunk), scalar.size)
    ]


def _assert_number_matches(actual: Any, expected: Any, label: str) -> None:
    if isinstance(expected, float):
        if not math.isclose(float(actual), expected, rel_tol=1e-6, abs_tol=1e-7):
            raise AssertionError(f"{label}: expected {expected!r}, got {actual!r}")
    elif actual != expected:
        raise AssertionError(f"{label}: expected {expected!r}, got {actual!r}")


def run_verification(seed: int, cases: int, working_set_bytes: int) -> dict[str, Any]:
    """Run randomized rectangular slices against independent Python indexing."""
    if cases <= 0:
        raise ValueError("cases must be positive")
    if working_set_bytes <= 0:
        raise ValueError("working_set_bytes must be positive")
    if working_set_bytes < 8:
        raise ValueError("working_set_bytes must fit one F64 element")

    rng = random.Random(seed)
    aggregate = {
        "seed": seed,
        "cases": cases,
        "working_set_bytes": working_set_bytes,
        "selected_bytes": 0,
        "bytes_visited": 0,
        "chunks": 0,
        "max_chunk_bytes": 0,
        "scalar_checks": 0,
        "reduction_checks": 0,
        "reduction_checksum": 0.0,
        "cast_checks": 0,
        "cast_selected_bytes": 0,
        "cast_max_chunk_bytes": 0,
    }

    with tempfile.TemporaryDirectory(prefix="tensor-slice-verify-") as temporary_dir:
        checkpoint_path = Path(temporary_dir) / "seeded.safetensors"
        expected_tensors = generate_checkpoint(checkpoint_path, seed=seed)
        with MappedSafetensors(checkpoint_path) as source:
            names = tuple(expected_tensors)
            for case_index in range(cases):
                name = rng.choice(names)
                dtype, shape, all_values = expected_tensors[name]
                info = source.tensors[name]
                if info.dtype != dtype or info.shape != shape:
                    raise AssertionError(f"checkpoint metadata mismatch for {name!r}")

                bounds_list: list[tuple[int, int]] = []
                for dimension in shape:
                    if dimension == 0:
                        bounds_list.append((0, 0))
                    elif case_index % 9 == 0 and not bounds_list:
                        empty_at = rng.randrange(dimension + 1)
                        bounds_list.append((empty_at, empty_at))
                    else:
                        start = rng.randrange(dimension)
                        stop = rng.randrange(start + 1, dimension + 1)
                        bounds_list.append((start, stop))
                bounds = tuple(bounds_list)
                plan = plan_slice(info, bounds)
                expected_values = _selected_values(shape, all_values, bounds)

                stream = iter_slice_chunks(source, plan, working_set_bytes)
                chunks = list(stream)
                actual_values = _unpack_chunks(dtype, chunks)
                if len(actual_values) != len(expected_values):
                    raise AssertionError(
                        f"case {case_index}: expected {len(expected_values)} elements, "
                        f"received {len(actual_values)}"
                    )
                for item_index, (actual, expected) in enumerate(zip(actual_values, expected_values)):
                    _assert_number_matches(actual, expected, f"case {case_index}, item {item_index}")

                expected_bytes = b"".join(_pack_scalar(dtype, value) for value in expected_values)
                if b"".join(chunks) != expected_bytes:
                    raise AssertionError(f"case {case_index}: streamed bytes differ from scalar oracle")
                if stream.stats.bytes_visited != plan.selected_bytes:
                    raise AssertionError(f"case {case_index}: stream byte count differs from selection")
                if stream.stats.max_chunk_bytes > working_set_bytes:
                    raise AssertionError(f"case {case_index}: chunk exceeded the configured bound")
                if any(len(chunk) % info.itemsize for chunk in chunks):
                    raise AssertionError(f"case {case_index}: chunk split a tensor element")

                aggregate["selected_bytes"] += plan.selected_bytes
                aggregate["bytes_visited"] += stream.stats.bytes_visited
                aggregate["chunks"] += stream.stats.chunks
                aggregate["max_chunk_bytes"] = max(
                    aggregate["max_chunk_bytes"], stream.stats.max_chunk_bytes
                )
                aggregate["scalar_checks"] += len(expected_values)

                if expected_values:
                    for operation in ("sum", "min", "max", "mean"):
                        result = reduce_slice(source, plan, operation, working_set_bytes)
                        if operation == "sum":
                            expected_result = sum(expected_values)
                        elif operation == "min":
                            expected_result = min(expected_values)
                        elif operation == "max":
                            expected_result = max(expected_values)
                        else:
                            expected_result = sum(expected_values) / len(expected_values)
                        _assert_number_matches(
                            result.value,
                            expected_result,
                            f"case {case_index} {operation} reduction",
                        )
                        if result.stats.max_chunk_bytes > working_set_bytes:
                            raise AssertionError(
                                f"case {case_index} {operation}: reduction exceeded chunk bound"
                            )
                        aggregate["reduction_checks"] += 1
                        aggregate["reduction_checksum"] += float(result.value)

            float_tensor_name = next(
                name for name, (dtype, _, _) in expected_tensors.items() if dtype == "F32"
            )
            dtype, shape, all_values = expected_tensors[float_tensor_name]
            info = source.tensors[float_tensor_name]
            bounds = tuple((0, dimension) for dimension in shape)
            plan = plan_slice(info, bounds)
            chunks = list(iter_cast_chunks(source, plan, "F16", working_set_bytes))
            expected_source = [
                struct.unpack("<f", _pack_scalar(dtype, value))[0] for value in all_values
            ]
            expected_cast = b"".join(_pack_scalar("F16", value) for value in expected_source)
            if b"".join(chunks) != expected_cast:
                raise AssertionError("F32-to-F16 cast differs from scalar conversion oracle")
            if any(len(chunk) > working_set_bytes for chunk in chunks):
                raise AssertionError("cast output chunk exceeded the configured bound")
            aggregate["cast_checks"] = len(all_values)
            aggregate["cast_selected_bytes"] = plan.selected_bytes
            aggregate["cast_max_chunk_bytes"] = max(map(len, chunks), default=0)

    if aggregate["max_chunk_bytes"] > working_set_bytes:
        raise AssertionError("a stream exceeded the configured working-set bound")
    return aggregate


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=731)
    parser.add_argument("--cases", type=int, default=100)
    parser.add_argument("--working-set-bytes", type=int, default=65536)
    args = parser.parse_args(argv)
    result = run_verification(args.seed, args.cases, args.working_set_bytes)
    print(json.dumps(result, sort_keys=True, separators=(",", ":")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
