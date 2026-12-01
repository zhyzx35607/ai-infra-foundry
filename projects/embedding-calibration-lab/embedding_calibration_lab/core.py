"""Bounded pair ingestion, similarity scores, calibration, and ranking metrics."""
from __future__ import annotations

import json
import math
from dataclasses import dataclass
from typing import TextIO


@dataclass(frozen=True)
class Pair:
    left: tuple[float, ...]
    right: tuple[float, ...]
    label: int
    slice: str


@dataclass(frozen=True)
class Example:
    score: float
    label: int
    slice: str


def _vector(value: object, line_number: int, name: str) -> tuple[float, ...]:
    if not isinstance(value, list) or not value:
        raise ValueError(f"line {line_number}: {name} must be a non-empty numeric array")
    result = []
    for item in value:
        if isinstance(item, bool) or not isinstance(item, (int, float)):
            raise TypeError(f"line {line_number}: {name} values must be numeric")
        number = float(item)
        if not math.isfinite(number):
            raise ValueError(f"line {line_number}: {name} values must be finite")
        result.append(number)
    return tuple(result)


def read_pairs(stream: TextIO, *, max_rows: int = 1_000_000,
               max_line_bytes: int = 1_000_000) -> list[Pair]:
    """Read validated JSONL while limiting both each line and total retained rows."""
    if max_rows < 1 or max_line_bytes < 1:
        raise ValueError("max_rows and max_line_bytes must be positive")
    rows: list[Pair] = []
    dimension: int | None = None
    for line_number, line in enumerate(stream, 1):
        if len(line.encode("utf-8")) > max_line_bytes:
            raise ValueError(f"line {line_number}: exceeds {max_line_bytes} byte limit")
        if not line.strip():
            continue
        if len(rows) >= max_rows:
            raise ValueError(f"input exceeds {max_rows} row limit")
        try:
            record = json.loads(line)
        except json.JSONDecodeError as exc:
            raise ValueError(f"line {line_number}: invalid JSON: {exc}") from exc
        if not isinstance(record, dict):
            raise TypeError(f"line {line_number}: expected an object")
        left = _vector(record.get("left"), line_number, "left")
        right = _vector(record.get("right"), line_number, "right")
        if len(left) != len(right):
            raise ValueError(f"line {line_number}: vector dimensions differ")
        if dimension is None:
            dimension = len(left)
        elif len(left) != dimension:
            raise ValueError(f"line {line_number}: expected dimension {dimension}")
        label = record.get("label")
        if isinstance(label, bool) or label not in (0, 1):
            raise ValueError(f"line {line_number}: label must be 0 or 1")
        slice_name = record.get("slice", "all")
        if not isinstance(slice_name, str) or not slice_name:
            raise ValueError(f"line {line_number}: slice must be a non-empty string")
        rows.append(Pair(left, right, int(label), slice_name))
    if not rows:
        raise ValueError("input contains no pairs")
    return rows


def similarity(left: tuple[float, ...], right: tuple[float, ...], metric: str) -> float:
    if len(left) != len(right):
        raise ValueError("vector dimensions differ")
    dot = math.fsum(a * b for a, b in zip(left, right))
    if metric == "dot":
        return dot
    if metric == "cosine":
        left_norm = math.sqrt(math.fsum(value * value for value in left))
        right_norm = math.sqrt(math.fsum(value * value for value in right))
        return dot / (left_norm * right_norm) if left_norm and right_norm else 0.0
    if metric == "euclidean":
        return -math.sqrt(math.fsum((a - b) ** 2 for a, b in zip(left, right)))
    raise ValueError(f"unknown metric {metric!r}")


def examples(pairs: list[Pair], metric: str) -> list[Example]:
    return [Example(similarity(row.left, row.right, metric), row.label, row.slice)
            for row in pairs]


def split_examples(rows: list[Example], validation_fraction: float) -> tuple[list[Example], list[Example]]:
    if not 0.0 < validation_fraction < 1.0:
        raise ValueError("validation fraction must be between 0 and 1")
    ordered = sorted(rows, key=lambda row: (row.slice, row.label, row.score))
    # Stable round-robin placement avoids dependence on input order and PRNG versions.
    train, validation = [], []
    for index, row in enumerate(ordered):
        bucket = index % 10
        if bucket < round(validation_fraction * 10):
            validation.append(row)
        else:
            train.append(row)
    if not train or not validation:
        raise ValueError("partition requires at least two examples")
    return train, validation


def _sigmoid(value: float) -> float:
    if value >= 0:
        return 1.0 / (1.0 + math.exp(-min(value, 700.0)))
    exp_value = math.exp(max(value, -700.0))
    return exp_value / (1.0 + exp_value)


def fit_temperature(rows: list[Example], iterations: int = 80) -> float:
    """Fit positive temperature by deterministic golden-section NLL minimization."""
    if not rows or len({row.label for row in rows}) < 2:
        return 1.0

    def loss(log_temperature: float) -> float:
        temperature = math.exp(log_temperature)
        return math.fsum(math.log1p(math.exp(min(50.0, -row.score / temperature)))
                         if row.label else math.log1p(math.exp(min(50.0, row.score / temperature)))
                         for row in rows) / len(rows)

    low, high = math.log(0.01), math.log(100.0)
    ratio = (math.sqrt(5.0) - 1.0) / 2.0
    left, right = high - ratio * (high - low), low + ratio * (high - low)
    for _ in range(iterations):
        if loss(left) <= loss(right):
            high, right = right, left
            left = high - ratio * (high - low)
        else:
            low, left = left, right
            right = low + ratio * (high - low)
    return math.exp((low + high) / 2.0)


def calibrated_probability(score: float, temperature: float) -> float:
    return _sigmoid(score / temperature)


def select_threshold(rows: list[Example]) -> dict[str, float]:
    if not rows:
        raise ValueError("threshold selection requires examples")
    candidates = sorted({row.score for row in rows})
    candidates = [math.nextafter(candidates[0], -math.inf), *candidates,
                  math.nextafter(candidates[-1], math.inf)]
    positives = sum(row.label for row in rows)
    best: tuple[float, float, float, float] | None = None
    for threshold in candidates:
        tp = sum(row.label == 1 and row.score >= threshold for row in rows)
        fp = sum(row.label == 0 and row.score >= threshold for row in rows)
        precision = tp / (tp + fp) if tp + fp else 0.0
        recall = tp / positives if positives else 0.0
        f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
        candidate = (f1, precision, recall, -threshold)
        if best is None or candidate > best:
            best = candidate
    assert best is not None
    return {"threshold": -best[3], "precision": best[1], "recall": best[2], "f1": best[0]}


def _auc(rows: list[Example]) -> float | None:
    positives = sum(row.label for row in rows)
    negatives = len(rows) - positives
    if not positives or not negatives:
        return None
    ordered = sorted(rows, key=lambda row: row.score)
    rank_sum, index = 0.0, 0
    while index < len(ordered):
        end = index + 1
        while end < len(ordered) and ordered[end].score == ordered[index].score:
            end += 1
        average_rank = ((index + 1) + end) / 2.0
        rank_sum += average_rank * sum(row.label for row in ordered[index:end])
        index = end
    return (rank_sum - positives * (positives + 1) / 2) / (positives * negatives)


def metrics(rows: list[Example], temperature: float, threshold: float,
            ece_bins: int = 10) -> dict[str, object]:
    probabilities = [calibrated_probability(row.score, temperature) for row in rows]
    brier = math.fsum((probability - row.label) ** 2
                      for probability, row in zip(probabilities, rows)) / len(rows)
    ece = 0.0
    for bin_index in range(ece_bins):
        members = [(row, probability) for row, probability in zip(rows, probabilities)
                   if min(int(probability * ece_bins), ece_bins - 1) == bin_index]
        if members:
            confidence = math.fsum(probability for _, probability in members) / len(members)
            accuracy = math.fsum(row.label for row, _ in members) / len(members)
            ece += len(members) / len(rows) * abs(confidence - accuracy)
    tp = sum(row.label == 1 and row.score >= threshold for row in rows)
    fp = sum(row.label == 0 and row.score >= threshold for row in rows)
    fn = sum(row.label == 1 and row.score < threshold for row in rows)
    precision = tp / (tp + fp) if tp + fp else 0.0
    recall = tp / (tp + fn) if tp + fn else 0.0
    ranked = sorted(rows, key=lambda row: row.score, reverse=True)
    dcg = math.fsum((2 ** row.label - 1) / math.log2(index + 2)
                    for index, row in enumerate(ranked))
    ideal = sorted((row.label for row in rows), reverse=True)
    idcg = math.fsum((2 ** label - 1) / math.log2(index + 2)
                     for index, label in enumerate(ideal))
    return {"count": len(rows), "brier_score": brier, "expected_calibration_error": ece,
            "precision": precision, "recall": recall, "true_positives": tp,
            "false_positives": fp, "false_negatives": fn, "roc_auc": _auc(rows),
            "ndcg": dcg / idcg if idcg else 0.0}


def histogram(rows: list[Example], bins: int = 10) -> dict[str, object]:
    scores = [row.score for row in rows]
    low, high = min(scores), max(scores)
    counts = [0] * bins
    for score in scores:
        index = 0 if low == high else min(int((score - low) / (high - low) * bins), bins - 1)
        counts[index] += 1
    return {"bins": bins, "minimum": low, "maximum": high, "counts": counts}


def report(rows: list[Example], *, metric: str, validation_fraction: float,
           ece_bins: int = 10) -> dict[str, object]:
    train, validation = split_examples(rows, validation_fraction)
    temperature = fit_temperature(train)
    operating_point = select_threshold(train)
    slices = {}
    for name in sorted({row.slice for row in validation}):
        members = [row for row in validation if row.slice == name]
        slices[name] = metrics(members, temperature, operating_point["threshold"], ece_bins)
    return {"schema_version": 1, "metric": metric, "partition": {
        "method": "sorted-round-robin-v1", "train_count": len(train),
        "validation_count": len(validation), "validation_fraction": validation_fraction},
        "calibration": {"method": "temperature_scaling", "temperature": temperature},
        "operating_point": operating_point,
        "validation": metrics(validation, temperature, operating_point["threshold"], ece_bins),
        "score_histogram": histogram(rows), "slices": slices}
