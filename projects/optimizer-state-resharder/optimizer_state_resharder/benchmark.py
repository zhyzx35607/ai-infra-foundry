"""Bounded-memory reshard benchmark with restart and scaling checks."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path

from .engine import compare_logical_state, execute_reshard, generate_fixture

MIB = 1024 * 1024


def _measure_child(manifest: Path, output: Path, target_world: int, buffer_bytes: int) -> dict[str, int]:
    """Run one reshard in a fresh process to measure its peak resident memory."""
    project_dir = Path(__file__).resolve().parent.parent
    result = subprocess.run(
        [
            sys.executable,
            "-m",
            "optimizer_state_resharder.benchmark",
            "--_measure",
            "--manifest",
            str(manifest),
            "--output",
            str(output),
            "--_target-world",
            str(target_world),
            "--buffer-bytes",
            str(buffer_bytes),
        ],
        cwd=project_dir,
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(result.stdout)


def _measure_mode(args: argparse.Namespace) -> int:
    execute_reshard(args.manifest, args.output, args.target_world, args.buffer_bytes)
    try:
        import resource
    except ImportError as exc:  # pragma: no cover - the benchmark host is POSIX
        raise RuntimeError("peak RSS measurement requires the POSIX resource module") from exc
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    # Linux reports KiB; macOS reports bytes. The assigned benchmark environment
    # is Linux, while the branch keeps this script usable on developer laptops.
    if sys.platform == "darwin":
        peak_bytes = int(peak)
    else:
        peak_bytes = int(peak * 1024)
    print(json.dumps({"peak_rss_bytes": peak_bytes}, sort_keys=True))
    return 0


def _fixture(root: Path, world_size: int, state_mib: int, seed: int) -> Path:
    # state_mib counts both moment tensors together. Float32 means eight payload
    # bytes per logical element (one value in each moment).
    elements = max(1, state_mib * MIB // 8)
    generate_fixture(root, world_size, [("benchmark.weight", (elements,), "float32", 37)], seed)
    return root / "manifest.json"


def run_benchmark(
    source_world: int,
    target_world: int,
    state_mib: int,
    buffer_mib: int,
    interrupt_and_resume: bool,
) -> None:
    if min(source_world, target_world, state_mib, buffer_mib) < 1:
        raise ValueError("world sizes, state size, and buffer size must all be positive")
    buffer_bytes = buffer_mib * MIB
    project_dir = Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix=".benchmark-", dir=project_dir) as scratch:
        root = Path(scratch)
        full_manifest = _fixture(root / "full-source", source_world, state_mib, 1812)
        full_output = root / "full-target"

        if interrupt_and_resume:
            interrupted = False
            try:
                execute_reshard(
                    full_manifest,
                    full_output,
                    target_world,
                    buffer_bytes,
                    interrupt_after_bytes=1,
                )
            except InterruptedError:
                interrupted = True
            if not interrupted:
                raise AssertionError("injected interruption did not interrupt execution")
            if full_output.exists() or (full_output / "manifest.json").exists():
                raise AssertionError("an interrupted reshard published a partial checkpoint")

        full_measurement = _measure_child(full_manifest, full_output, target_world, buffer_bytes)
        compare_logical_state(full_manifest, full_manifest.parent, full_output / "manifest.json", full_output)

        # Compare a smaller checkpoint in a separate process. A fixed buffer
        # should keep peak RSS nearly flat as the logical state grows.
        baseline_mib = max(1, state_mib // 16)
        if baseline_mib == state_mib:
            baseline_mib = max(1, state_mib // 2)
        baseline_manifest = _fixture(root / "small-source", source_world, baseline_mib, 1813)
        baseline_output = root / "small-target"
        baseline_measurement = _measure_child(baseline_manifest, baseline_output, target_world, buffer_bytes)
        compare_logical_state(
            baseline_manifest,
            baseline_manifest.parent,
            baseline_output / "manifest.json",
            baseline_output,
        )

        full_rss = full_measurement["peak_rss_bytes"]
        baseline_rss = baseline_measurement["peak_rss_bytes"]
        delta = abs(full_rss - baseline_rss)
        allowed_delta = max(2 * buffer_bytes, 8 * MIB)
        if delta > allowed_delta:
            raise AssertionError(
                f"peak RSS scaled with checkpoint size: {full_rss} vs {baseline_rss} bytes"
            )
        if full_rss > 128 * MIB + 4 * buffer_bytes:
            raise AssertionError(f"peak RSS exceeds the bounded-memory budget: {full_rss} bytes")

        print(json.dumps({
            "source_world": source_world,
            "target_world": target_world,
            "state_mib": state_mib,
            "baseline_state_mib": baseline_mib,
            "buffer_mib": buffer_mib,
            "full_peak_rss_mib": round(full_rss / MIB, 2),
            "baseline_peak_rss_mib": round(baseline_rss / MIB, 2),
            "peak_rss_delta_mib": round(delta / MIB, 2),
            "restart_verified": interrupt_and_resume,
            "no_partial_publication": interrupt_and_resume,
        }, sort_keys=True))


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-world", type=int, default=7)
    parser.add_argument("--target-world", type=int, default=3)
    parser.add_argument("--state-mib", type=int, default=256)
    parser.add_argument("--buffer-mib", type=int, default=4)
    parser.add_argument("--interrupt-and-resume", action="store_true")
    parser.add_argument("--_measure", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--manifest", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--output", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--_target-world", type=int, dest="measure_target_world", help=argparse.SUPPRESS)
    parser.add_argument("--buffer-bytes", type=int, help=argparse.SUPPRESS)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args._measure:
        if args.manifest is None or args.output is None or args.measure_target_world is None or args.buffer_bytes is None:
            parser.error("internal measurement arguments are incomplete")
        args.target_world = args.measure_target_world
        return _measure_mode(args)
    run_benchmark(args.source_world, args.target_world, args.state_mib, args.buffer_mib, args.interrupt_and_resume)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
