"""Bounded JSONL ingestion, deterministic k-means PQ, encoding, and evaluation."""

from __future__ import annotations

import json
import math
import random
from collections.abc import Iterable
from dataclasses import asdict, dataclass
from pathlib import Path


@dataclass(frozen=True)
class Codebook:
    dimension: int
    subspaces: int
    centroids: list[list[list[float]]]
    seed: int
    iterations: int

    def to_json(self) -> str:
        return json.dumps(asdict(self), sort_keys=True, separators=(",", ":")) + "\n"

    @classmethod
    def from_json(cls, raw: str) -> Codebook:
        obj = json.loads(raw)
        cb = cls(**obj)
        if cb.dimension <= 0 or cb.subspaces <= 0 or cb.dimension % cb.subspaces:
            raise ValueError("invalid codebook dimensions")
        width = cb.dimension // cb.subspaces
        if len(cb.centroids) != cb.subspaces or not cb.centroids or not cb.centroids[0]:
            raise ValueError("invalid codebook centroid layout")
        size = len(cb.centroids[0])
        if any(len(s) != size or any(len(c) != width for c in s) for s in cb.centroids):
            raise ValueError("invalid codebook centroid shape")
        if any(not math.isfinite(x) for s in cb.centroids for c in s for x in c):
            raise ValueError("codebook values must be finite")
        return cb


@dataclass(frozen=True)
class Evaluation:
    rows: int
    mean_squared_error: float
    mean_squared_error_per_subspace: list[float]


def load_vectors(
    path: str | Path,
    *,
    dimension: int | None = None,
    max_rows: int = 1_000_000,
    max_line_bytes: int = 1_000_000,
    subspaces: int = 1,
) -> list[list[float]]:
    if max_rows <= 0 or max_line_bytes <= 0 or subspaces <= 0:
        raise ValueError("limits and subspaces must be positive")
    rows: list[list[float]] = []
    expected = dimension
    with open(path, "rb") as stream:
        for line_no, raw in enumerate(stream, 1):
            if len(raw) > max_line_bytes:
                raise ValueError(f"line {line_no} exceeds byte limit")
            if not raw.strip():
                continue
            if len(rows) >= max_rows:
                raise ValueError("row limit exceeded")
            try:
                item = json.loads(raw)
            except (UnicodeDecodeError, json.JSONDecodeError) as exc:
                raise ValueError(f"invalid JSON on line {line_no}") from exc
            if isinstance(item, dict):
                item = item.get("vector")
            if not isinstance(item, list) or not item:
                raise ValueError(f"line {line_no} must contain a nonempty numeric vector")
            if any(
                isinstance(x, bool) or not isinstance(x, (int, float)) or not math.isfinite(x)
                for x in item
            ):
                raise ValueError(f"line {line_no} contains a non-finite or nonnumeric value")
            if expected is None:
                expected = len(item)
            if len(item) != expected or expected % subspaces:
                raise ValueError(f"line {line_no} has invalid dimension for {subspaces} subspaces")
            rows.append([float(x) for x in item])
    if not rows:
        raise ValueError("input contains no vectors")
    return rows


def train(
    vectors: list[list[float]],
    *,
    subspaces: int,
    clusters: int,
    seed: int = 0,
    max_iterations: int = 100,
    tolerance: float = 1e-8,
) -> Codebook:
    if not vectors or subspaces <= 0 or clusters <= 0 or max_iterations <= 0 or tolerance < 0:
        raise ValueError("invalid training input or limits")
    dim = len(vectors[0])
    if (
        dim == 0
        or dim % subspaces
        or any(len(v) != dim or any(not math.isfinite(x) for x in v) for v in vectors)
    ):
        raise ValueError("vectors must be finite and share a dimension divisible by subspaces")
    if clusters > len(vectors):
        raise ValueError("clusters cannot exceed training row count")
    width = dim // subspaces
    rng = random.Random(seed)
    books: list[list[list[float]]] = []
    used_iterations = 0
    for part in range(subspaces):
        points = [v[part * width : (part + 1) * width] for v in vectors]
        centers = [list(points[i]) for i in rng.sample(range(len(points)), clusters)]
        for iteration in range(1, max_iterations + 1):
            groups: list[list[list[float]]] = [[] for _ in centers]
            for point in points:
                idx = min(
                    range(clusters),
                    key=lambda i: (sum((a - b) ** 2 for a, b in zip(point, centers[i])), i),
                )
                groups[idx].append(point)
            updated = []
            for i, group in enumerate(groups):
                if group:
                    updated.append([sum(p[d] for p in group) / len(group) for d in range(width)])
                else:
                    updated.append(centers[i])
            shift = max(sum((a - b) ** 2 for a, b in zip(x, y)) for x, y in zip(centers, updated))
            centers = updated
            used_iterations = max(used_iterations, iteration)
            if shift <= tolerance * tolerance:
                break
        books.append(centers)
    return Codebook(dim, subspaces, books, seed, used_iterations)


def encode(vectors: Iterable[list[float]], codebook: Codebook) -> list[list[int]]:
    width = codebook.dimension // codebook.subspaces
    result = []
    for vector in vectors:
        if len(vector) != codebook.dimension or any(not math.isfinite(x) for x in vector):
            raise ValueError("vector dimension or finiteness does not match codebook")
        codes = []
        for part, centers in enumerate(codebook.centroids):
            point = vector[part * width : (part + 1) * width]
            codes.append(
                min(
                    range(len(centers)),
                    key=lambda i: (sum((a - b) ** 2 for a, b in zip(point, centers[i])), i),
                )
            )
        result.append(codes)
    return result


def evaluate(vectors: list[list[float]], codebook: Codebook) -> Evaluation:
    codes = encode(vectors, codebook)
    width = codebook.dimension // codebook.subspaces
    errors = [0.0] * codebook.subspaces
    for vector, row_codes in zip(vectors, codes):
        for part, index in enumerate(row_codes):
            center = codebook.centroids[part][index]
            errors[part] += (
                sum((a - b) ** 2 for a, b in zip(vector[part * width : (part + 1) * width], center))
                / width
            )
    per = [e / len(vectors) for e in errors]
    return Evaluation(len(vectors), sum(per) / len(per), per)
