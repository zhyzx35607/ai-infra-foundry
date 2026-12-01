import io
import json
from pathlib import Path

import pytest

from embedding_calibration_lab.core import (
    Example,
    calibrated_probability,
    examples,
    metrics,
    read_pairs,
    report,
    select_threshold,
    similarity,
)


def test_jsonl_validation_and_similarity_metrics():
    pairs = read_pairs(io.StringIO('{"left":[3,4],"right":[3,4],"label":1}\n'))
    row = pairs[0]
    assert similarity(row.left, row.right, "cosine") == pytest.approx(1)
    assert similarity(row.left, row.right, "dot") == 25
    assert similarity(row.left, row.right, "euclidean") == 0
    with pytest.raises(ValueError, match="finite"):
        read_pairs(io.StringIO('{"left":[1],"right":[NaN],"label":0}\n'))
    with pytest.raises(ValueError, match="dimension"):
        read_pairs(io.StringIO('{"left":[1],"right":[1],"label":0}\n'
                               '{"left":[1,2],"right":[1,2],"label":0}\n'))


def test_operating_point_and_metrics_hand_computable():
    rows = [Example(0.9, 1, "x"), Example(0.8, 0, "x"),
            Example(0.2, 1, "x"), Example(0.1, 0, "x")]
    operating = select_threshold(rows)
    assert operating == {"threshold": 0.2, "precision": 2 / 3, "recall": 1.0, "f1": 0.8}
    result = metrics(rows, temperature=1.0, threshold=0.2)
    assert result["roc_auc"] == pytest.approx(0.75)
    assert result["ndcg"] == pytest.approx(0.9197207891481876)
    assert result["true_positives"] == 2
    assert result["false_positives"] == 1
    assert calibrated_probability(0, 1) == 0.5


def test_fixture_reports_are_deterministic_and_include_slices():
    fixture = Path(__file__).parents[1] / "fixtures" / "synthetic.jsonl"
    with fixture.open(encoding="utf-8") as stream:
        rows = examples(read_pairs(stream), "cosine")
    first = report(rows, metric="cosine", validation_fraction=0.2)
    second = report(rows, metric="cosine", validation_fraction=0.2)
    assert first == second
    assert first["partition"]["validation_count"] > 0
    assert first["score_histogram"]["counts"]
    assert first["slices"]
    json.dumps(first, allow_nan=False)
