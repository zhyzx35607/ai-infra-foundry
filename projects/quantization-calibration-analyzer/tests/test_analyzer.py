"""Behavioral checks for calibration, validation, and the JSON CLI."""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

PROJECT = Path(__file__).resolve().parents[1]
FIXTURE = PROJECT / "tests" / "fixtures" / "synthetic.jsonl"
sys.path.insert(0, str(PROJECT))

from quantization_calibration_analyzer.core import ValidationError, analyze, load_samples


def test_calibration_metrics_and_channel_partition_are_reproducible():
    records = list(load_samples(FIXTURE))
    first = analyze(records, axis=0, percentile=75, histogram_bins=4, error_budget=0.01)
    second = analyze(records, axis=0, percentile=75, histogram_bins=4, error_budget=0.01)

    assert first == second
    assert first["schema_version"] == 1
    assert first["tensors"][0]["strategies"]["minmax"][0]["saturation_rate"] == 0
    channels = first["tensors"][1]["strategies"]["minmax"]
    assert [metric["value_count"] for metric in channels] == [4, 4]
    assert all(metric["mae"] >= 0 and metric["rmse"] >= metric["mae"] for metric in channels)
    assert any(diagnostic["strategy"] == "percentile" for diagnostic in first["diagnostics"])


def test_streaming_loader_and_analyzer_reject_bad_shapes_nonfinite_and_limits():
    with pytest.raises(ValidationError, match="shape"):
        analyze([{"shape": [2], "values": [1.0]}])
    with pytest.raises(ValidationError, match="non-finite"):
        analyze([{"shape": [1], "values": [float("nan")]}])
    with pytest.raises(ValidationError, match="max_values"):
        list(load_samples(FIXTURE, max_values=7))


def test_cli_writes_byte_deterministic_json_report(tmp_path):
    env = os.environ.copy()
    env["PYTHONPATH"] = str(PROJECT)
    outputs = [tmp_path / "first.json", tmp_path / "second.json"]
    for output in outputs:
        result = subprocess.run(
            [sys.executable, "-m", "quantization_calibration_analyzer", str(FIXTURE),
             "--output", str(output), "--axis", "0", "--percentile", "75",
             "--histogram-bins", "4"],
            cwd=PROJECT, env=env, check=True, capture_output=True, text=True,
        )
        assert result.stdout == ""
    assert outputs[0].read_bytes() == outputs[1].read_bytes()
    report = json.loads(outputs[0].read_text())
    assert report["tensors"][1]["strategies"]["minmax"][0]["value_count"] == 4
