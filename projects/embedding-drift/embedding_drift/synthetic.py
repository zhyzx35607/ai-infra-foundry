"""Deterministic synthetic embedding streams and resource benchmark."""
from __future__ import annotations

import json
import random
import sys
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
        started = perf_counter()
        for _ in range(rows):
            summary.add([rng.gauss(0.0, 1.0) for _ in range(dimension)])
        elapsed = perf_counter() - started
        retained_bytes = sys.getsizeof(summary) + sys.getsizeof(summary.dimensions)
        retained_bytes += sum(sys.getsizeof(item) for item in summary.dimensions)
        retained_bytes += sys.getsizeof(summary.projections)
        retained_bytes += sum(sys.getsizeof(item) for item in summary.projections)
        retained_bytes += sys.getsizeof(summary.norm_histogram.counts)
        retained_bytes += sum(sys.getsizeof(hist.counts) +
                              sum(sys.getsizeof(count) for count in hist.counts)
                              for hist in summary.projection_histograms)
        results.append({"rows": rows, "dimension": dimension, "seconds": elapsed,
                        "rows_per_second": rows / elapsed if elapsed else 0.0,
                        "retained_summary_bytes_estimate": retained_bytes,
                        "summary_count": summary.count})
    return results
