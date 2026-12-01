"""Strict JSONL ingestion with explicit per-line and row limits."""
from __future__ import annotations

import json
import math
from pathlib import Path
from typing import TextIO

from .summary import Summary


def ingest(stream: TextIO, summary: Summary, *, max_rows: int = 10_000_000,
           max_line_bytes: int = 1_000_000) -> int:
    if max_rows < 1 or max_line_bytes < 1:
        raise ValueError("max_rows and max_line_bytes must be positive")
    count = 0
    for line_number, line in enumerate(stream, 1):
        if len(line.encode("utf-8")) > max_line_bytes:
            raise ValueError(f"line {line_number}: exceeds {max_line_bytes} byte limit")
        if not line.strip():
            continue
        if count >= max_rows:
            raise ValueError(f"input exceeds {max_rows} row limit")
        try:
            record = json.loads(line)
        except (json.JSONDecodeError, UnicodeError) as exc:
            raise ValueError(f"line {line_number}: invalid JSON: {exc}") from exc
        vector = record.get("embedding") if isinstance(record, dict) else record
        if not isinstance(vector, list) or any(isinstance(v, bool) or not isinstance(v, (int, float)) for v in vector):
            raise ValueError(f"line {line_number}: expected a numeric embedding array")
        try:
            values = [float(v) for v in vector]
        except (OverflowError, ValueError) as exc:
            raise ValueError(f"line {line_number}: embedding values must be finite numbers") from exc
        if any(not math.isfinite(v) for v in values):
            raise ValueError(f"line {line_number}: embedding values must be finite")
        try:
            summary.add(values)
        except ValueError as exc:
            raise ValueError(f"line {line_number}: {exc}") from exc
        count += 1
    return count


def load_summary(path: str | Path, dimension: int, **kwargs: int) -> Summary:
    summary = Summary(dimension=dimension, **{k: v for k, v in kwargs.items()
                                               if k in {"seed", "projection_count", "histogram_bins"}})
    with open(path, encoding="utf-8") as stream:
        ingest(stream, summary, max_rows=kwargs.get("max_rows", 10_000_000),
               max_line_bytes=kwargs.get("max_line_bytes", 1_000_000))
    if not summary.count:
        raise ValueError("input contains no embeddings")
    return summary
