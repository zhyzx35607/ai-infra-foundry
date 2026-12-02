"""Streaming calibration algorithms and reproducible error reports."""

from __future__ import annotations

import json
import math
from collections.abc import Iterable, Iterator
from pathlib import Path
from typing import TextIO


class ValidationError(ValueError):
    """Raised for malformed or unsafe tensor input."""


def load_samples(source: str | Path | TextIO, *, max_bytes: int = 64_000_000,
                 max_values: int = 10_000_000) -> Iterator[dict]:
    """Read JSONL tensor records with byte and element limits, one record at a time."""
    if type(max_bytes) is not int or max_bytes <= 0:
        raise ValidationError("max_bytes must be a positive integer")
    if type(max_values) is not int or max_values <= 0:
        raise ValidationError("max_values must be a positive integer")
    close = False
    if isinstance(source, (str, Path)):
        path = Path(source)
        if path.stat().st_size > max_bytes:
            raise ValidationError(f"input exceeds max_bytes={max_bytes}")
        stream = path.open(encoding="utf-8")
        close = True
    else:
        stream = source
    consumed = 0
    total = 0
    try:
        for line_number, line in enumerate(stream, 1):
            consumed += len(line.encode("utf-8"))
            if consumed > max_bytes:
                raise ValidationError(f"input exceeds max_bytes={max_bytes}")
            if not line.strip():
                continue
            try:
                record = json.loads(line)
            except json.JSONDecodeError as exc:
                raise ValidationError(f"line {line_number}: invalid JSON: {exc.msg}") from exc
            if not isinstance(record, dict) or not {"shape", "values"} <= record.keys():
                raise ValidationError(f"line {line_number}: expected object with shape and values")
            values = record["values"]
            shape = record["shape"]
            if not isinstance(shape, list) or not shape or any(type(n) is not int or n <= 0 for n in shape):
                raise ValidationError(f"line {line_number}: shape must contain positive integer dimensions")
            count = math.prod(shape)
            if not isinstance(values, list) or count != len(values):
                raise ValidationError(f"line {line_number}: shape has {count} elements but values do not match")
            total += count
            if total > max_values:
                raise ValidationError(f"input exceeds max_values={max_values}")
            name = record.get("name", f"tensor_{line_number}")
            if not isinstance(name, str) or not name:
                raise ValidationError(f"line {line_number}: name must be a non-empty string")
            yield {"name": name, "shape": shape, "values": values}
    finally:
        if close:
            stream.close()


def _validate_tensor(item: dict, index: int) -> tuple[str, list[int], list[float]]:
    if not isinstance(item, dict) or not {"shape", "values"} <= item.keys():
        raise ValidationError(f"sample {index}: expected shape and values")
    shape = item["shape"]
    values = item["values"]
    if not isinstance(shape, (list, tuple)) or not shape or any(type(n) is not int or n <= 0 for n in shape):
        raise ValidationError(f"sample {index}: shape must contain positive integer dimensions")
    if not isinstance(values, (list, tuple)) or math.prod(shape) != len(values):
        raise ValidationError(f"sample {index}: shape does not match flat values")
    converted = []
    for offset, value in enumerate(values):
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise ValidationError(f"sample {index} value {offset}: expected number")
        try:
            number = float(value)
        except (OverflowError, ValueError) as exc:
            raise ValidationError(f"sample {index} value {offset}: outside finite float range") from exc
        if not math.isfinite(number):
            raise ValidationError(f"sample {index} value {offset}: non-finite value")
        converted.append(number)
    return str(item.get("name", f"tensor_{index}")), list(shape), converted


def _channels(values: list[float], shape: list[int], axis: int | None) -> list[list[float]]:
    if axis is None:
        return [values]
    axis = axis if axis >= 0 else len(shape) + axis
    if not 0 <= axis < len(shape):
        raise ValidationError(f"axis {axis} is out of range for rank {len(shape)}")
    stride = math.prod(shape[axis + 1:])
    width = shape[axis]
    outer = math.prod(shape[:axis])
    result = [[] for _ in range(width)]
    for o in range(outer):
        base = o * width * stride
        for c in range(width):
            result[c].extend(values[base + c * stride:base + (c + 1) * stride])
    return result


def _quantize(values: list[float], bits: int, signed: bool, lo: float, hi: float) -> tuple[float, int, list[float]]:
    qmin = -(1 << (bits - 1)) if signed else 0
    qmax = (1 << (bits - 1)) - 1 if signed else (1 << bits) - 1
    # Affine quantization must represent real zero, including for one-sided data.
    lo, hi = min(lo, 0.0), max(hi, 0.0)
    if hi <= lo:
        scale = max(abs(lo), 1.0) / (qmax - qmin)
    else:
        scale = (hi - lo) / (qmax - qmin)
    zero = min(qmax, max(qmin, round(qmin - lo / scale)))
    reconstructed = [min(qmax, max(qmin, round(value / scale + zero))) * scale - zero * scale
                     for value in values]
    return scale, zero, reconstructed


def _bounds(values: list[float], strategy: str, percentile: float, bins: int) -> tuple[float, float]:
    low, high = min(values), max(values)
    if strategy == "minmax" or low == high:
        return low, high
    sorted_values = sorted(values)
    if strategy == "percentile":
        tail = (100 - percentile) / 200
        return (sorted_values[int(tail * (len(values) - 1))],
                sorted_values[int((1 - tail) * (len(values) - 1))])
    if strategy == "histogram":
        if bins < 2:
            raise ValidationError("histogram_bins must be at least 2")
        counts = [0] * bins
        span = high - low
        for value in values:
            slot = min(bins - 1, int((value - low) / span * bins))
            counts[slot] += 1
        tail_count = max(0, int((100 - percentile) / 200 * len(values)))
        cumulative = 0
        left = 0
        for left, count in enumerate(counts):
            cumulative += count
            if cumulative > tail_count:
                break
        cumulative = 0
        right = bins - 1
        for right in range(bins - 1, -1, -1):
            cumulative += counts[right]
            if cumulative > tail_count:
                break
        return low + left * span / bins, low + (right + 1) * span / bins
    raise ValidationError(f"unknown strategy {strategy!r}")


def analyze(samples: Iterable[dict], *, strategies: tuple[str, ...] = ("minmax", "percentile", "histogram"),
            bits: int = 8, axis: int | None = None, percentile: float = 99.9,
            histogram_bins: int = 2048, signed: bool = True,
            error_budget: float | None = None) -> dict:
    """Compare calibration strategies; sample records contain flat values and an explicit shape."""
    if type(bits) is not int or not 2 <= bits <= 16:
        raise ValidationError("bits must be an integer in [2, 16]")
    if not math.isfinite(percentile) or not 0 < percentile <= 100:
        raise ValidationError("percentile must be in (0, 100]")
    if not strategies or any(s not in {"minmax", "percentile", "histogram"} for s in strategies):
        raise ValidationError("strategies must contain minmax, percentile, or histogram")
    if error_budget is not None and (not math.isfinite(error_budget) or error_budget < 0):
        raise ValidationError("error_budget must be finite and non-negative")
    tensor_results = []
    for index, item in enumerate(samples, 1):
        name, shape, values = _validate_tensor(item, index)
        channel_values = _channels(values, shape, axis)
        comparisons = {}
        for strategy in strategies:
            metrics = []
            for channel, data in enumerate(channel_values):
                lo, hi = _bounds(data, strategy, percentile, histogram_bins)
                scale, zero, reconstructed = _quantize(data, bits, signed, lo, hi)
                errors = [actual - estimate for actual, estimate in zip(data, reconstructed)]
                clipped = sum(value < lo or value > hi for value in data)
                metrics.append({"channel": channel if axis is not None else None,
                                "scale": scale, "zero_point": zero,
                                "mae": sum(abs(error) for error in errors) / len(errors),
                                "rmse": math.sqrt(sum(error * error for error in errors) / len(errors)),
                                "saturation_rate": clipped / len(data),
                                "clipped_values": clipped, "value_count": len(data),
                                "calibration_min": lo, "calibration_max": hi})
            comparisons[strategy] = metrics
        tensor_results.append({"name": name, "shape": shape, "axis": axis, "strategies": comparisons})
    if not tensor_results:
        raise ValidationError("at least one tensor sample is required")
    diagnostics = []
    if error_budget is not None:
        for tensor in tensor_results:
            for strategy, channels in tensor["strategies"].items():
                for metric in channels:
                    if metric["rmse"] > error_budget:
                        diagnostics.append({"severity": "warning", "tensor": tensor["name"],
                                            "strategy": strategy, "channel": metric["channel"],
                                            "message": f"RMSE {metric['rmse']:.8g} exceeds error budget {error_budget:.8g}; consider more bits or a less aggressive clipping percentile."})
    return {"schema_version": 1, "quantization": {"bits": bits, "signed": signed,
            "axis": axis, "percentile": percentile, "histogram_bins": histogram_bins},
            "tensors": tensor_results, "error_budget": error_budget,
            "diagnostics": diagnostics}
