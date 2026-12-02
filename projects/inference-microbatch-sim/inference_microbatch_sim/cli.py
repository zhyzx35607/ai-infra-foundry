"""JSONL scenario I/O and reproducible synthetic workload generation."""

from __future__ import annotations

import argparse
import json
import math
import random
import sys
from collections.abc import Iterable
from pathlib import Path
from typing import Any, TextIO

SCHEMA_VERSION = 1


def generate_scenario(
    *,
    seed: int,
    count: int,
    arrival_rate: float = 1.0,
    mean_service_time: float = 0.05,
    deadline_factor: float = 2.0,
    cancellation_probability: float = 0.0,
    policy: dict[str, Any] | None = None,
    service_model: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Generate a deterministic Poisson-arrival workload with optional cancels.

    Times are seconds. ``arrival_rate`` is requests per second. Deadlines are
    relative to each request's arrival time, and cancellation times are
    absolute simulation times.
    """
    if count < 0:
        raise ValueError("count must be non-negative")
    if not math.isfinite(arrival_rate) or arrival_rate <= 0:
        raise ValueError("arrival_rate must be finite and positive")
    if not math.isfinite(mean_service_time) or mean_service_time <= 0:
        raise ValueError("mean_service_time must be finite and positive")
    if not math.isfinite(deadline_factor) or deadline_factor <= 0:
        raise ValueError("deadline_factor must be finite and positive")
    if not 0 <= cancellation_probability <= 1:
        raise ValueError("cancellation_probability must be in [0, 1]")

    rng = random.Random(seed)
    requests = []
    cancellations = []
    arrival = 0.0
    for index in range(count):
        if index:
            arrival += rng.expovariate(arrival_rate)
        service_time = rng.expovariate(1.0 / mean_service_time)
        request_id = f"r{index:06d}"
        requests.append({
            "id": request_id,
            "arrival": arrival,
            "deadline": arrival + deadline_factor * mean_service_time,
            "work": service_time,
        })
        if rng.random() < cancellation_probability:
            # Cancellation is after arrival and strictly before the typical
            # deadline, while still allowing cancellation during service.
            delay = rng.random() * deadline_factor * mean_service_time
            cancellations.append({"request_id": request_id, "time": arrival + delay})

    return {
        "schema_version": SCHEMA_VERSION,
        "kind": "scenario",
        "seed": seed,
        "requests": requests,
        "cancellations": cancellations,
        "policy": policy or {"mode": "maximum_wait", "max_wait": 0.005, "max_batch": 8},
        "service": service_model or {"type": "per_request", "work_aggregation": "max", "per_work_time": 1.0},
    }


def validate_scenario(scenario: dict[str, Any], line_number: int | None = None) -> None:
    where = f"line {line_number}: " if line_number is not None else ""
    if scenario.get("schema_version") != SCHEMA_VERSION:
        raise ValueError(f"{where}schema_version must be {SCHEMA_VERSION}")
    if scenario.get("kind", "scenario") != "scenario":
        raise ValueError(f"{where}kind must be 'scenario'")
    if not isinstance(scenario.get("requests"), list):
        raise TypeError(f"{where}requests must be an array")
    if not isinstance(scenario.get("policy"), dict):
        raise TypeError(f"{where}policy must be an object")
    if not isinstance(scenario.get("service", scenario.get("service_model")), dict):
        raise TypeError(f"{where}service or service_model must be an object")
    if not isinstance(scenario.get("cancellations", []), list):
        raise TypeError(f"{where}cancellations must be an array")


def read_scenarios(stream: TextIO) -> Iterable[dict[str, Any]]:
    for line_number, raw in enumerate(stream, 1):
        if not raw.strip():
            continue
        try:
            scenario = json.loads(raw)
        except json.JSONDecodeError as exc:
            raise ValueError(f"line {line_number}: invalid JSON: {exc.msg}") from exc
        if not isinstance(scenario, dict):
            raise TypeError(f"line {line_number}: each record must be an object")
        validate_scenario(scenario, line_number)
        yield scenario


def write_jsonl(records: Iterable[dict[str, Any]], stream: TextIO) -> None:
    for record in records:
        stream.write(json.dumps(record, sort_keys=True, separators=(",", ":"), allow_nan=False))
        stream.write("\n")


def _simulate(scenario: dict[str, Any]) -> dict[str, Any]:
    # Kept lazy so ``generate`` and schema validation work without loading the
    # engine. The engine contract consumes a plain scenario mapping.
    from .engine import run_simulation

    report = run_simulation(
        requests=scenario["requests"],
        cancellations=scenario.get("cancellations", []),
        policy=scenario["policy"],
        service=scenario.get("service", scenario.get("service_model", {})),
        duration=scenario.get("duration"),
    )
    if hasattr(report, "to_dict"):
        report = report.to_dict()
    if not isinstance(report, dict):
        raise TypeError("engine.simulate must return a mapping or an object with to_dict()")
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Deterministic inference microbatch queue simulator")
    commands = parser.add_subparsers(dest="command", required=True)

    generate = commands.add_parser("generate", help="write one seeded synthetic scenario as JSONL")
    generate.add_argument("--seed", type=int, required=True)
    generate.add_argument("--count", type=int, required=True)
    generate.add_argument("--arrival-rate", type=float, default=1.0)
    generate.add_argument("--mean-service-time", type=float, default=0.05)
    generate.add_argument("--deadline-factor", type=float, default=2.0)
    generate.add_argument("--cancellation-probability", type=float, default=0.0)
    generate.add_argument("--output", type=Path, default=Path("-"))

    run = commands.add_parser("run", aliases=["replay"], help="run scenarios from versioned JSONL")
    run.add_argument("input", type=Path, nargs="?", default=Path("-"))
    run.add_argument("--output", type=Path, default=Path("-"))

    args = parser.parse_args(argv)
    try:
        if args.command == "generate":
            scenario = generate_scenario(
                seed=args.seed,
                count=args.count,
                arrival_rate=args.arrival_rate,
                mean_service_time=args.mean_service_time,
                deadline_factor=args.deadline_factor,
                cancellation_probability=args.cancellation_probability,
            )
            validate_scenario(scenario)
            out = sys.stdout if args.output == Path("-") else args.output.open("w", encoding="utf-8", newline="\n")
            try:
                write_jsonl([scenario], out)
            finally:
                if out is not sys.stdout:
                    out.close()
            return 0

        in_stream = sys.stdin if args.input == Path("-") else args.input.open("r", encoding="utf-8")
        out = sys.stdout if args.output == Path("-") else args.output.open("w", encoding="utf-8", newline="\n")
        try:
            reports = []
            for index, scenario in enumerate(read_scenarios(in_stream)):
                reports.append({
                    "schema_version": SCHEMA_VERSION,
                    "kind": "report",
                    "scenario_index": index,
                    "report": _simulate(scenario),
                })
            write_jsonl(reports, out)
        finally:
            if in_stream is not sys.stdin:
                in_stream.close()
            if out is not sys.stdout:
                out.close()
        return 0
    except (OSError, ValueError, TypeError, ImportError) as exc:
        print(f"inference-microbatch-sim: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
