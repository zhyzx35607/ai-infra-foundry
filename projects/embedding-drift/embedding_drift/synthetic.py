"""Deterministic synthetic embedding streams and resource benchmark."""
from __future__ import annotations

import json
import random
import tracemalloc
from pathlib import Path
from time import perf_counter


def generate(path: str | Path, *, rows: int, dimension: int, seed: int = 17,
             shift: float = 0.0) -> None:
    if rows < 1 or dimension < 1:
        raise ValueError("rows and dimension must be positive")
    rng = random.Random(seed)
    with open(path, "w", encoding="utf-8") as stream:
        for _ in range(rows):
            vector = [rng.gauss(shift if i == 0 else 0.0, 1.0) for i in range(dimension)]
            stream.write(json.dumps({"embedding": vector}, separators=(",", ":")) + "\n")


def benchmark(*, sizes: list[int], dimension: int, seed: int = 17) -> list[dict[str, float | int]]:
    from .summary import Summary
    results = []
    for rows in sizes:
        rng = random.Random(seed)
        summary = Summary(dimension, seed=seed)
        tracemalloc.start()
        started = perf_counter()
        for _ in range(rows):
            summary.add([rng.gauss(0.0, 1.0) for _ in range(dimension)])
        elapsed = perf_counter() - started
        _, peak = tracemalloc.get_traced_memory()
        tracemalloc.stop()
        results.append({"rows": rows, "dimension": dimension, "seconds": elapsed,
                        "rows_per_second": rows / elapsed if elapsed else 0.0,
                        "peak_traced_bytes": peak, "summary_count": summary.count})
    return results
