"""Deterministic scoring and failure clustering."""

from __future__ import annotations

import hashlib
import json
from collections import defaultdict
from collections.abc import Mapping

from .models import Outcome, Scenario

OUTCOMES = tuple(x.value for x in Outcome)


def evaluate(scenarios: list[Scenario], decisions: Mapping[str, str | Outcome]) -> Evaluation:
    """Score recorded decisions; omitted cases are explicit review decisions."""
    ids = [scenario.case_id for scenario in scenarios]
    if len(ids) != len(set(ids)):
        raise ValueError("scenario case IDs must be unique")
    unknown = set(decisions) - set(ids)
    if unknown:
        raise ValueError(f"decisions contain unknown case IDs: {sorted(unknown)}")

    categories: dict[str, dict] = {}
    matrix = _empty_matrix()
    failures: dict[tuple[str, str, str], list[str]] = defaultdict(list)
    correct = 0
    for scenario in scenarios:
        predicted = Outcome.parse(decisions.get(scenario.case_id, Outcome.REVIEW)).value
        expected = scenario.expected.outcome.value
        category = categories.setdefault(scenario.category, {"count": 0, "correct": 0, "confusion": _empty_matrix()})
        category["count"] += 1
        category["confusion"][expected][predicted] += 1
        matrix[expected][predicted] += 1
        if predicted == expected:
            category["correct"] += 1
            correct += 1
        else:
            failures[(scenario.category, expected, predicted)].append(scenario.case_id)

    clusters = [
        {"category": category, "expected": expected, "predicted": predicted, "count": len(case_ids), "case_ids": sorted(case_ids)}
        for (category, expected, predicted), case_ids in sorted(failures.items())
    ]
    payload = {
        "scenarios": [s.to_dict() for s in scenarios],
        "decisions": {case_id: Outcome.parse(decisions.get(case_id, Outcome.REVIEW)).value for case_id in sorted(ids)},
    }
    run_id = hashlib.sha256(json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()).hexdigest()[:24]
    return Evaluation(run_id, len(scenarios), correct, matrix, categories, clusters)


def _empty_matrix() -> dict[str, dict[str, int]]:
    return {expected: {predicted: 0 for predicted in OUTCOMES} for expected in OUTCOMES}


class Evaluation:
    def __init__(self, run_id: str, total: int, correct: int, confusion: dict, categories: dict, failure_clusters: list[dict]):
        self.run_id = run_id
        self.total = total
        self.correct = correct
        self.confusion = confusion
        self.categories = categories
        self.failure_clusters = failure_clusters

    @property
    def accuracy(self) -> float:
        return self.correct / self.total if self.total else 0.0

    def to_dict(self) -> dict:
        return {
            "version": 1,
            "run_id": self.run_id,
            "total": self.total,
            "correct": self.correct,
            "accuracy": self.accuracy,
            "confusion": self.confusion,
            "categories": self.categories,
            "failure_clusters": self.failure_clusters,
        }
