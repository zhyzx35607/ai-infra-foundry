import json
import subprocess
import sys

import pytest

from vector_search_evaluator.engine import CandidateResult, Query, Vector, evaluate, exact_top_k


def test_exact_ties_metrics_and_quality_scores():
    vectors = [Vector("b", (1.0, 0.0)), Vector("a", (-1.0, 0.0)), Vector("c", (0.0, 2.0))]
    query = Query("q", (0.0, 0.0))
    assert exact_top_k(vectors, query, 2) == ["a", "b"]
    assert exact_top_k(vectors, Query("dot", (1.0, 0.0)), 2, "dot") == ["b", "c"]
    assert exact_top_k(vectors, Query("cos", (1.0, 0.0)), 2, "cosine") == ["b", "c"]

    report = evaluate(vectors, [query], [CandidateResult("q", ("b", "a"), 2.0)], 2)
    assert report.recall_at_k == 1.0
    assert report.precision_at_k == 1.0
    assert report.rank_quality == pytest.approx((1 / 1 + 1 / 1.584962500721156) /
                                                (1 / 1 + 1 / 1.584962500721156))
    assert report.latency_ms == {"count": 1, "mean": 2.0, "p50": 2.0, "p95": 2.0, "max": 2.0}


def test_incomplete_candidates_missing_and_invalid_ids():
    vectors = [Vector("near", (0.0,)), Vector("far", (5.0,))]
    queries = [Query("present", (0.1,)), Query("missing", (4.9,))]
    report = evaluate(vectors, queries, [CandidateResult("present", ("unknown",), 1.0)], 1)
    assert report.missing_query_ids == ["missing"]
    assert report.invalid_candidate_ids == {"present": ["unknown"]}
    assert report.recall_at_k == 0.0
    assert report.precision_at_k == 0.0


def test_dimension_and_finite_validation():
    with pytest.raises(ValueError, match="dimension"):
        evaluate([Vector("v", (0.0,))], [Query("q", (0.0, 1.0))], [], 1)
    with pytest.raises(ValueError, match="finite"):
        Vector("v", (float("inf"),))


def test_cli_compares_multiple_results_and_emits_json(tmp_path):
    vectors = tmp_path / "vectors.jsonl"
    queries = tmp_path / "queries.jsonl"
    first = tmp_path / "first.jsonl"
    second = tmp_path / "second.jsonl"
    vectors.write_text('{"id":"a","values":[0]}\n{"id":"b","values":[2]}\n')
    queries.write_text('{"id":"q","values":[0.1]}\n')
    first.write_text('{"query_id":"q","ids":["a"],"latency_ms":0.5}\n')
    second.write_text('{"query_id":"q","ids":["b"]}\n')
    completed = subprocess.run(
        [sys.executable, "-m", "vector_search_evaluator", "--vectors", str(vectors),
         "--queries", str(queries), "--results", str(first), str(second), "-k", "1"],
        text=True, capture_output=True, check=True,
    )
    payload = json.loads(completed.stdout)
    reports = payload["evaluations"]
    assert reports[str(first)]["recall_at_k"] == 1.0
    assert reports[str(second)]["recall_at_k"] == 0.0
