"""Behavioral reconstruction checks for flattened optimizer moments."""

from __future__ import annotations

import argparse
import random
import tempfile
from pathlib import Path

from .engine import compare_logical_state, execute_reshard, generate_fixture
from .planner import plan_reshard
from .schema import load_manifest


def verify(seed: int, cases: int) -> None:
    if cases < 1:
        raise ValueError("--cases must be at least 1")
    rng = random.Random(seed)
    project_dir = Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix=".verify-", dir=project_dir) as scratch:
        root = Path(scratch)
        for case in range(cases):
            parameter_count = rng.randint(1, 7)
            # Frequent tiny states make empty source and target rank partitions
            # part of routine coverage, while larger cases exercise crossings.
            upper = 5 if case % 10 == 0 else 96
            specs = []
            total_elements = 0
            for index in range(parameter_count):
                count = rng.randint(1, upper)
                total_elements += count
                shape = (count,) if count < 4 or count % 2 else (count // 2, 2)
                dtype = rng.choice(("float32", "float64"))
                step = rng.randint(0, 1_000_000)
                specs.append((f"case{case:04d}.parameter{index:03d}", shape, dtype, step))

            source_world = rng.randint(1, 9)
            if case % 10 == 0:
                target_world = total_elements + rng.randint(1, 3)
            else:
                target_world = rng.randint(1, 9)

            fixture_dir = root / f"source-{case:04d}"
            output_dir = root / f"target-{case:04d}"
            source = generate_fixture(fixture_dir, source_world, specs, seed + case)
            plan = plan_reshard(source, target_world)
            if case % 10 == 0 and not any(
                not shard.intervals for shard in plan.shards
            ):
                raise AssertionError(f"case {case}: planned target has no empty rank")

            execute_reshard(fixture_dir / "manifest.json", output_dir, target_world, 97)
            target = load_manifest(output_dir / "manifest.json")
            source_meta = [(p.id, p.shape, p.dtype, p.step) for p in source.parameters]
            target_meta = [(p.id, p.shape, p.dtype, p.step) for p in target.parameters]
            if source_meta != target_meta:
                raise AssertionError(f"case {case}: parameter identity or step metadata changed")
            compare_logical_state(
                fixture_dir / "manifest.json",
                fixture_dir,
                output_dir / "manifest.json",
                output_dir,
            )

    print(f"verified {cases} reshardings (seed={seed}; moments element-exact; steps preserved)")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=1812)
    parser.add_argument("--cases", type=int, default=200)
    args = parser.parse_args(argv)
    verify(args.seed, args.cases)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
