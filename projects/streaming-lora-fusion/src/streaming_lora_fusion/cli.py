"""Command-line interface for streaming LoRA fusion."""

from __future__ import annotations

import argparse
import ctypes
import json
import math
import os
import shutil
import sys
import tempfile
from pathlib import Path
from typing import Any

import numpy as np

from . import __version__
from .core import merge_tiles
from .tensor_io import TensorSource, sha256_file, write_safetensors_stream
from .verification import run_benchmark, run_verify


_FORMAT = "streaming-lora-fusion/v1"
_A_SUFFIX = ".lora_A.weight"
_B_SUFFIX = ".lora_B.weight"
_OUTPUT_DTYPES = {"F16": np.dtype("float16"), "F32": np.dtype("float32"), "F64": np.dtype("float64")}


def _json_print(value: object) -> None:
    print(json.dumps(value, indent=2, sort_keys=True, allow_nan=False))


def _finite_number(value: object, label: str) -> float:
    if isinstance(value, bool):
        raise ValueError(f"{label} must be a finite number")
    try:
        result = float(value)
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError(f"{label} must be a finite number") from exc
    if not math.isfinite(result):
        raise ValueError(f"{label} must be a finite number")
    return result


def _load_manifest(path: Path) -> list[dict[str, Any]]:
    try:
        manifest = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise ValueError(f"cannot read adapter manifest {path.name}: {exc}") from exc
    if not isinstance(manifest, dict):
        raise ValueError("adapter manifest must be a JSON object")
    if set(manifest) != {"format", "adapters"}:
        unknown = sorted(set(manifest) - {"format", "adapters"})
        missing = sorted({"format", "adapters"} - set(manifest))
        details = []
        if unknown:
            details.append(f"unknown fields: {', '.join(unknown)}")
        if missing:
            details.append(f"missing fields: {', '.join(missing)}")
        raise ValueError("invalid manifest (" + "; ".join(details) + ")")
    if manifest["format"] != _FORMAT:
        raise ValueError(f"unsupported manifest format: {manifest['format']!r}")
    entries = manifest["adapters"]
    if not isinstance(entries, list) or not entries:
        raise ValueError("manifest 'adapters' must be a non-empty array")

    normalized: list[dict[str, Any]] = []
    names: set[str] = set()
    for index, entry in enumerate(entries):
        label = f"adapter {index}"
        if not isinstance(entry, dict):
            raise ValueError(f"{label} must be an object")
        allowed = {"path", "name", "weight", "alpha"}
        extra = sorted(set(entry) - allowed)
        if extra:
            raise ValueError(f"{label} has unsupported fields: {', '.join(extra)}")
        if "path" not in entry or not isinstance(entry["path"], str) or not entry["path"]:
            raise ValueError(f"{label} requires a non-empty path")
        name_value = entry.get("name", Path(entry["path"]).stem)
        if not isinstance(name_value, str) or not name_value.strip():
            raise ValueError(f"{label} name must be a non-empty string")
        name = name_value.strip()
        if name in names:
            raise ValueError(f"duplicate adapter name: {name}")
        names.add(name)
        weight = _finite_number(entry.get("weight", 1.0), f"{label} weight")
        alpha = entry.get("alpha")
        if alpha is not None:
            alpha = _finite_number(alpha, f"{label} alpha")
            if alpha <= 0:
                raise ValueError(f"{label} alpha must be positive")
        normalized.append({
            "name": name,
            "path": (path.parent / entry["path"]).resolve(),
            "weight": weight,
            "alpha": alpha,
        })
    return normalized


def _adapter_tensor_names(source: TensorSource, adapter_name: str) -> dict[str, dict[str, str]]:
    pairs: dict[str, dict[str, str]] = {}
    for tensor_name in source.names:
        if tensor_name.endswith(_A_SUFFIX):
            target, kind = tensor_name[: -len(_A_SUFFIX)], "A"
        elif tensor_name.endswith(_B_SUFFIX):
            target, kind = tensor_name[: -len(_B_SUFFIX)], "B"
        else:
            lower_name = tensor_name.lower()
            if "lora" in lower_name or "modules_to_save" in lower_name or "magnitude" in lower_name:
                raise ValueError(
                    f"adapter {adapter_name!r} contains unsupported variant tensor {tensor_name!r}"
                )
            raise ValueError(
                f"adapter {adapter_name!r} contains unexpected tensor {tensor_name!r}; "
                f"only {_A_SUFFIX} and {_B_SUFFIX} tensors are supported"
            )
        if not target:
            raise ValueError(f"adapter {adapter_name!r} has an empty base tensor name")
        item = pairs.setdefault(target, {})
        if kind in item:
            raise ValueError(f"adapter {adapter_name!r} repeats {kind} for {target!r}")
        item[kind] = tensor_name
    if not pairs:
        raise ValueError(f"adapter {adapter_name!r} has no LoRA factor tensors")
    for target, pair in sorted(pairs.items()):
        if set(pair) != {"A", "B"}:
            raise ValueError(
                f"adapter {adapter_name!r} target {target!r} must contain both A and B factors"
            )
    return pairs


def _validate_adapter_config(path: Path, adapter_name: str) -> Path | None:
    """Reject PEFT config options whose semantics are outside this merger.

    The manifest supplies the scaling values. A colocated PEFT config is
    consulted only to prevent config-only variants from being mistaken for
    ordinary LoRA when they happen to use the same factor tensor names.
    """
    config_path = (path if path.is_dir() else path.parent) / "adapter_config.json"
    if not config_path.exists():
        return None
    try:
        config = json.loads(config_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise ValueError(f"cannot read adapter config for {adapter_name!r}: {exc}") from exc
    if not isinstance(config, dict):
        raise ValueError(f"adapter config for {adapter_name!r} must be a JSON object")

    peft_type = config.get("peft_type")
    if peft_type is not None and str(peft_type).upper() != "LORA":
        raise ValueError(
            f"adapter {adapter_name!r} has unsupported PEFT type {peft_type!r}; only LORA is supported"
        )
    for option in ("use_dora", "use_rslora", "fan_in_fan_out", "use_qalora", "lora_bias"):
        value = config.get(option, False)
        if not isinstance(value, bool):
            raise ValueError(f"adapter {adapter_name!r} config option {option!r} must be boolean")
        if value:
            raise ValueError(f"adapter {adapter_name!r} uses unsupported config option {option!r}")

    bias = config.get("bias", "none")
    if bias is not None and (not isinstance(bias, str) or bias.lower() != "none"):
        raise ValueError(f"adapter {adapter_name!r} uses unsupported bias option {bias!r}")
    for option in (
        "modules_to_save",
        "rank_pattern",
        "alpha_pattern",
        "layer_replication",
        "target_parameters",
        "loftq_config",
        "megatron_config",
    ):
        value = config.get(option)
        if value not in (None, {}, []):
            raise ValueError(f"adapter {adapter_name!r} uses unsupported config option {option!r}")
    return config_path


def _load_adapters(
    manifest_path: Path,
    base_shapes: dict[str, tuple[int, int]],
) -> tuple[dict[str, list[tuple[np.ndarray, np.ndarray, float]]], list[dict[str, object]], list[dict[str, object]]]:
    entries = _load_manifest(manifest_path)
    by_target: dict[str, list[tuple[np.ndarray, np.ndarray, float]]] = {}
    provenance: list[dict[str, object]] = []
    input_sources: list[dict[str, object]] = []

    for entry in entries:
        name = entry["name"]
        path = entry["path"]
        config_path = _validate_adapter_config(path, name)
        with TensorSource(path) as source:
            pairs = _adapter_tensor_names(source, name)
            target_scales: dict[str, dict[str, object]] = {}
            for target, tensors in sorted(pairs.items()):
                if target not in base_shapes:
                    raise ValueError(f"adapter {name!r} targets unknown base weight {target!r}")
                a = source.load(tensors["A"])
                b = source.load(tensors["B"])
                if a.ndim != 2 or b.ndim != 2:
                    raise ValueError(f"adapter {name!r} factors for {target!r} must be 2-D")
                rank, input_width = a.shape
                output_width, b_rank = b.shape
                rows, cols = base_shapes[target]
                if rank <= 0 or b_rank != rank or input_width != cols or output_width != rows:
                    raise ValueError(
                        f"adapter {name!r} shapes for {target!r} are A{a.shape}, B{b.shape}; "
                        f"expected A[rank,{cols}] and B[{rows},rank]"
                    )
                alpha = entry["alpha"] if entry["alpha"] is not None else float(rank)
                scale = entry["weight"] * alpha / rank
                if not math.isfinite(scale) or abs(scale) > np.finfo(np.float32).max:
                    raise ValueError(f"adapter {name!r} scale for {target!r} is outside FP32 range")
                by_target.setdefault(target, []).append((a, b, scale))
                target_scales[target] = {
                    "rank": int(rank),
                    "weight": entry["weight"],
                    "alpha": alpha,
                    "effective_scale": scale,
                }
            provenance.append({
                "name": name,
                "file": path.name,
                "targets": target_scales,
            })
            input_sources.append({
                "adapter": name,
                "sha256": source.source_digests(),
                **({"config_sha256": sha256_file(config_path)} if config_path else {}),
            })
    return by_target, provenance, input_sources


def _cast_output(tile: np.ndarray, dtype_code: str) -> np.ndarray:
    try:
        dtype = _OUTPUT_DTYPES[dtype_code]
    except KeyError as exc:
        raise ValueError(
            f"base dtype {dtype_code} cannot be represented by NumPy; "
            "this format supports F16, F32, and F64 weights"
        ) from exc
    return np.asarray(tile, dtype=dtype)


def _tensor_records(
    source: TensorSource,
    adapters: dict[str, list[tuple[np.ndarray, np.ndarray, float]]],
    tile_rows: int,
):
    for name in source.names:
        shape = source.shape(name)
        source.validate_linear_weight(name)
        if source.dtype(name) not in _OUTPUT_DTYPES:
            raise ValueError(
                f"base tensor {name!r} uses {source.dtype(name)}; "
                "NumPy output supports F16, F32, and F64 only"
            )
        if any(dim <= 0 for dim in shape):
            raise ValueError(f"base tensor {name!r} has an empty dimension: {shape}")
        rows, cols = shape

        def chunks(tensor_name: str = name, matrix_shape: tuple[int, int] = shape):
            for start, tile in merge_tiles(
                matrix_shape,
                lambda lo, hi, key=tensor_name: source.read_rows(key, lo, hi),
                adapters.get(tensor_name, ()),
                tile_rows,
            ):
                del start
                yield _cast_output(tile, source.dtype(tensor_name))

        yield name, shape, source.dtype(name), chunks()


def _write_provenance(path: Path, data: dict[str, object]) -> None:
    encoded = (json.dumps(data, indent=2, sort_keys=True, allow_nan=False) + "\n").encode("utf-8")
    with open(path, "xb") as stream:
        stream.write(encoded)
        stream.flush()
        os.fsync(stream.fileno())


def _publish_directory(stage: Path, destination: Path) -> None:
    """Atomically move a staged directory without replacing any path."""
    if os.path.lexists(destination):
        raise FileExistsError(f"output path already exists: {destination}")
    if sys.platform == "linux":
        libc = ctypes.CDLL(None, use_errno=True)
        renameat2 = getattr(libc, "renameat2", None)
        if renameat2 is None:
            raise OSError("atomic no-replace directory publication requires renameat2")
        renameat2.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
        renameat2.restype = ctypes.c_int
        # Linux AT_FDCWD and RENAME_NOREPLACE. This also rejects dangling
        # symlinks and empty directories created after our preflight check.
        result = renameat2(-100, os.fsencode(stage), -100, os.fsencode(destination), 1)
        if result != 0:
            error_number = ctypes.get_errno()
            raise OSError(error_number, os.strerror(error_number), os.fspath(destination))
        return
    # On platforms without renameat2, use their native same-filesystem rename
    # after the explicit no-overwrite check above.
    os.rename(stage, destination)


def merge_model(base_path: Path, manifest_path: Path, output_path: Path, tile_rows: int) -> dict[str, object]:
    if tile_rows <= 0:
        raise ValueError("tile_rows must be positive")
    if os.path.lexists(output_path):
        raise FileExistsError(f"output path already exists: {output_path}")
    parent = output_path.parent
    parent.mkdir(parents=True, exist_ok=True)
    stage = Path(tempfile.mkdtemp(prefix=f".{output_path.name}.", dir=parent))
    try:
        with TensorSource(base_path) as base:
            base_shapes: dict[str, tuple[int, int]] = {}
            for name in base.names:
                base.validate_linear_weight(name)
                if base.dtype(name) not in _OUTPUT_DTYPES:
                    raise ValueError(
                        f"base tensor {name!r} uses {base.dtype(name)}; "
                        "this NumPy format supports F16, F32, and F64 only"
                    )
                shape = base.shape(name)
                if any(dim <= 0 for dim in shape):
                    raise ValueError(f"base tensor {name!r} has an empty dimension: {shape}")
                base_shapes[name] = (shape[0], shape[1])

            adapters, adapter_provenance, adapter_sources = _load_adapters(
                manifest_path, base_shapes
            )
            for target in adapters:
                if target not in base_shapes:
                    raise ValueError(f"adapter target {target!r} is not present in the base")

            base_digests = base.source_digests()
            output_file = stage / "model.safetensors"
            write_safetensors_stream(
                output_file,
                _tensor_records(base, adapters, tile_rows),
                metadata={"format": _FORMAT, "tool_version": __version__},
                staging_dir=stage,
            )
            output_shapes = [
                {"name": name, "shape": list(base.shape(name)), "dtype": base.dtype(name)}
                for name in base.names
            ]

        provenance: dict[str, object] = {
            "format": _FORMAT,
            "tool_version": __version__,
            "base": {"source_digests": base_digests},
            "manifest_sha256": sha256_file(manifest_path),
            "adapters": adapter_provenance,
            "adapter_sources": adapter_sources,
            "tile_rows": tile_rows,
            "output": {"file": "model.safetensors", "tensors": output_shapes},
        }
        _write_provenance(stage / "provenance.json", provenance)
        # Directory rename publishes the complete model and provenance in one
        # atomic same-filesystem operation. Recheck immediately before publish.
        if os.path.lexists(output_path):
            raise FileExistsError(f"output path already exists: {output_path}")
        _publish_directory(stage, output_path)
        return provenance
    except Exception:
        shutil.rmtree(stage, ignore_errors=True)
        raise


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="streaming-lora-fusion",
        description="Memory-bounded LoRA fusion for named linear safetensors weights",
    )
    commands = parser.add_subparsers(dest="command", required=True)

    merge = commands.add_parser("merge", help="apply adapters and publish a merged checkpoint")
    merge.add_argument("--base", required=True, type=Path, help="base safetensors file or shard directory")
    merge.add_argument("--adapters", required=True, type=Path, help="adapter manifest JSON")
    merge.add_argument("--output", required=True, type=Path, help="new output directory")
    merge.add_argument("--tile-rows", type=int, default=128)

    inspect = commands.add_parser("inspect", help="list tensor names, shapes, and dtypes")
    inspect.add_argument("--input", required=True, type=Path, help="safetensors file or shard directory")

    verify = commands.add_parser("verify", help="compare tiled results with a dense reference")
    verify.add_argument("--seed", type=int, default=1705)
    verify.add_argument("--cases", type=int, default=100)

    benchmark = commands.add_parser("benchmark", help="measure bounded tiled merge memory and speed")
    benchmark.add_argument("--rows", type=int, default=8192)
    benchmark.add_argument("--cols", type=int, default=4096)
    benchmark.add_argument("--rank", type=int, default=16)
    benchmark.add_argument("--tile-rows", type=int, default=128)
    benchmark.add_argument("--assert-no-full-update-allocation", action="store_true")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _parser()
    args = parser.parse_args(argv)
    try:
        if args.command == "merge":
            provenance = merge_model(
                args.base.resolve(), args.adapters.resolve(), args.output.resolve(), args.tile_rows
            )
            _json_print({"status": "ok", "output": str(args.output), "provenance": provenance})
        elif args.command == "inspect":
            with TensorSource(args.input) as source:
                entries = []
                for name in source.names:
                    shape = source.shape(name)
                    dtype = source.dtype(name)
                    entries.append({
                        "name": name,
                        "shape": list(shape),
                        "dtype": dtype,
                        "supported_linear_weight": len(shape) == 2 and dtype in _OUTPUT_DTYPES,
                    })
                _json_print({"input": args.input.name, "tensors": entries})
        elif args.command == "verify":
            _json_print(run_verify(args.seed, args.cases))
        elif args.command == "benchmark":
            _json_print(run_benchmark(
                args.rows,
                args.cols,
                args.rank,
                args.tile_rows,
                args.assert_no_full_update_allocation,
            ))
        else:  # pragma: no cover - argparse enforces the command set.
            parser.error(f"unknown command {args.command}")
        return 0
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
