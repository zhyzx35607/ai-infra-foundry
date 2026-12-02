import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from heap_trace_lifetime import AnalysisError, Analyzer, AnalyzerConfig


def test_pairing_peak_lifetime_and_remaining_allocations():
    analyzer = Analyzer(AnalyzerConfig(grouping="tag"))
    analyzer.consume({"type": "alloc", "id": "a", "timestamp": 10, "size": 8, "tag": "request"})
    analyzer.consume({"type": "alloc", "id": "b", "timestamp": 11, "size": 4, "tag": "cache"})
    analyzer.consume({"type": "free", "id": "a", "timestamp": 20})
    result = analyzer.summary()
    assert (result["peak_bytes"], result["live_bytes"], result["live_allocations"]) == (12, 4, 1)
    assert result["lifetime_histogram"][0] == 1
    assert result["live_allocations_at_end"][0]["id"] == "b"


def test_duplicate_identity_and_out_of_order_timestamps():
    analyzer = Analyzer()
    analyzer.consume({"type": "alloc", "id": 1, "timestamp": 20, "size": 3})
    with pytest.raises(AnalysisError, match="duplicate"):
        analyzer.consume({"type": "alloc", "id": 1, "timestamp": 21, "size": 5})
    analyzer.consume({"type": "free", "id": 1, "timestamp": 25})
    analyzer.consume({"type": "alloc", "id": 2, "timestamp": 2, "size": 1})
    assert analyzer.summary()["out_of_order_events"] == 1


def test_skip_policy_and_bounded_cohorts():
    analyzer = Analyzer(AnalyzerConfig(malformed="skip", grouping="tag", max_cohorts=1))
    analyzer.consume({"type": "alloc", "id": "a", "timestamp": 0, "size": 1, "tag": "first"})
    analyzer.consume({"type": "alloc", "id": "bad", "timestamp": 1, "size": -1})
    analyzer.consume({"type": "alloc", "id": "b", "timestamp": 2, "size": 2, "tag": "second"})
    result = analyzer.summary()
    assert result["malformed_events"] == 1
    assert len(result["cohorts"]) == 2
    assert {cohort["key"] for cohort in result["cohorts"]} == {"first", "<other>"}


def test_cli_large_generated_trace_has_known_peak_and_final_live_bytes(tmp_path):
    trace = tmp_path / "large.jsonl"
    count = 20_000
    expected_peak = count * 7
    with trace.open("w", encoding="utf-8") as stream:
        for index in range(count):
            stream.write(json.dumps({"type": "alloc", "id": index, "timestamp": index, "size": 7}) + "\n")
        for index in range(count // 2):
            stream.write(json.dumps({"type": "free", "id": index, "timestamp": count + index}) + "\n")
    result = subprocess.run(
        [sys.executable, "-m", "heap_trace_lifetime", str(trace)],
        cwd=Path(__file__).parents[1],
        env={**os.environ, "PYTHONPATH": str(Path(__file__).parents[1])},
        check=True,
        capture_output=True,
        text=True,
    )
    summary = json.loads(result.stdout)
    assert summary["peak_bytes"] == expected_peak
    assert summary["live_bytes"] == (count // 2) * 7
