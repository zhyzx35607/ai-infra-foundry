"""Validated vector models and deterministic exact/approximate search scoring."""

from __future__ import annotations

from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from math import isfinite, log2, sqrt


@dataclass(frozen=True)
class Vector:
    vector_id: str
    values: tuple[float, ...]

    def __post_init__(self) -> None:
        if not self.vector_id:
            raise ValueError("vector_id must be non-empty")
        if not self.values:
            raise ValueError("vectors must have at least one dimension")
        if any(not isfinite(value) for value in self.values):
            raise ValueError("vector coordinates must be finite numbers")


@dataclass(frozen=True)
class Query:
    query_id: str
    values: tuple[float, ...]

    def __post_init__(self) -> None:
        if not self.query_id:
            raise ValueError("query_id must be non-empty")
        if not self.values or any(not isfinite(value) for value in self.values):
            raise ValueError("query values must be a non-empty sequence of finite numbers")


@dataclass(frozen=True)
class CandidateResult:
    query_id: str
    vector_ids: tuple[str, ...]
    latency_ms: float | None = None

    def __post_init__(self) -> None:
        if not self.query_id or any(not value for value in self.vector_ids):
            raise ValueError("query and vector IDs must be non-empty")
        if len(self.vector_ids) != len(set(self.vector_ids)):
            raise ValueError(f"duplicate candidate IDs for query {self.query_id!r}")
        if self.latency_ms is not None and (not isfinite(self.latency_ms) or self.latency_ms < 0):
            raise ValueError("latency_ms must be a finite non-negative number")


def _distance(left: Sequence[float], right: Sequence[float], metric: str) -> float:
    if metric == "euclidean":
        return sqrt(sum((a - b) ** 2 for a, b in zip(left, right)))
    if metric == "squared_euclidean":
        return sum((a - b) ** 2 for a, b in zip(left, right))
    if metric == "cosine":
        left_norm = sqrt(sum(value * value for value in left))
        right_norm = sqrt(sum(value * value for value in right))
        if left_norm == 0 or right_norm == 0:
            raise ValueError("cosine distance is undefined for zero vectors")
        return 1.0 - sum(a * b for a, b in zip(left, right)) / (left_norm * right_norm)
    if metric == "dot":
        return -sum(a * b for a, b in zip(left, right))
    raise ValueError(f"unsupported metric {metric!r}")


def _validate_collection(vectors: Sequence[Vector], queries: Sequence[Query], dimension: int) -> None:
    if dimension <= 0:
        raise ValueError("dimension must be positive")
    for item in (*vectors, *queries):
        if len(item.values) != dimension:
            raise ValueError(f"{item.__class__.__name__.lower()} {item.vector_id if isinstance(item, Vector) else item.query_id!r} has dimension {len(item.values)}, expected {dimension}")
    ids = [vector.vector_id for vector in vectors]
    if len(ids) != len(set(ids)):
        raise ValueError("vector IDs must be unique")
    query_ids = [query.query_id for query in queries]
    if len(query_ids) != len(set(query_ids)):
        raise ValueError("query IDs must be unique")


def exact_top_k(vectors: Sequence[Vector], query: Query, k: int, metric: str = "euclidean") -> list[str]:
    """Return nearest vector IDs, breaking equal distances by lexicographic ID."""
    if k <= 0:
        raise ValueError("k must be positive")
    if metric not in {"euclidean", "squared_euclidean", "cosine", "dot"}:
        raise ValueError(f"unsupported metric {metric!r}")
    if any(len(vector.values) != len(query.values) for vector in vectors):
        raise ValueError("vector and query dimensions must match")
    ranked = sorted(vectors, key=lambda vector: (_distance(vector.values, query.values, metric), vector.vector_id))
    return [vector.vector_id for vector in ranked[:k]]


@dataclass
class Evaluation:
    metric: str
    k: int
    query_count: int
    missing_query_ids: list[str]
    unknown_query_ids: list[str]
    invalid_candidate_ids: dict[str, list[str]]
    per_query: list[dict]
    recall_at_k: float
    precision_at_k: float
    rank_quality: float
    latency_ms: dict[str, float | None]

    def to_dict(self) -> dict:
        return {
            "version": 1, "metric": self.metric, "k": self.k, "query_count": self.query_count,
            "missing_query_ids": self.missing_query_ids, "unknown_query_ids": self.unknown_query_ids,
            "invalid_candidate_ids": self.invalid_candidate_ids, "per_query": self.per_query,
            "recall_at_k": self.recall_at_k, "precision_at_k": self.precision_at_k,
            "rank_quality": self.rank_quality, "latency_ms": self.latency_ms,
        }


def evaluate(
    vectors: Sequence[Vector], queries: Sequence[Query], results: Iterable[CandidateResult],
    k: int, metric: str = "euclidean", dimension: int | None = None,
) -> Evaluation:
    """Score candidate ranks against exact top-k and report absent/invalid coverage."""
    if k <= 0:
        raise ValueError("k must be positive")
    dimension = dimension if dimension is not None else (len(vectors[0].values) if vectors else 0)
    _validate_collection(vectors, queries, dimension)
    query_by_id = {query.query_id: query for query in queries}
    result_by_id: dict[str, CandidateResult] = {}
    for result in results:
        if result.query_id in result_by_id:
            raise ValueError(f"duplicate result record for query {result.query_id!r}")
        result_by_id[result.query_id] = result
    missing = sorted(set(query_by_id) - set(result_by_id))
    unknown = sorted(set(result_by_id) - set(query_by_id))
    vector_ids = {vector.vector_id for vector in vectors}
    rows = []
    recalls, precisions, qualities, latencies = [], [], [], []
    invalid = {}
    for query in queries:
        result = result_by_id.get(query.query_id)
        candidates = list(result.vector_ids[:k]) if result else []
        bad = sorted(set(candidates) - vector_ids)
        if bad:
            invalid[query.query_id] = bad
        truth = exact_top_k(vectors, query, min(k, len(vectors)), metric)
        truth_set = set(truth)
        returned_valid = [value for value in candidates if value in vector_ids]
        hits = len(truth_set.intersection(returned_valid))
        recall = hits / len(truth) if truth else 1.0
        precision = hits / k
        dcg = sum((1.0 / log2(rank + 1)) for rank, value in enumerate(candidates, start=1) if value in truth_set)
        ideal = sum(1.0 / log2(rank + 1) for rank in range(1, len(truth) + 1))
        quality = dcg / ideal if ideal else 1.0
        latency = result.latency_ms if result else None
        recalls.append(recall)
        precisions.append(precision)
        qualities.append(quality)
        if latency is not None:
            latencies.append(latency)
        rows.append({"query_id": query.query_id, "ground_truth": truth, "candidates": candidates,
                     "recall_at_k": recall, "precision_at_k": precision,
                     "rank_quality": quality, "latency_ms": latency})
    avg = lambda values: sum(values) / len(values) if values else 0.0
    sorted_latencies = sorted(latencies)
    percentile = lambda p: sorted_latencies[min(len(sorted_latencies) - 1, max(0, int((len(sorted_latencies) - 1) * p)))] if sorted_latencies else None
    return Evaluation(metric, k, len(queries), missing, unknown, invalid, rows,
                      avg(recalls), avg(precisions), avg(qualities),
                      {"count": len(latencies), "mean": avg(latencies) if latencies else None,
                       "p50": percentile(0.50), "p95": percentile(0.95), "max": max(latencies) if latencies else None})
