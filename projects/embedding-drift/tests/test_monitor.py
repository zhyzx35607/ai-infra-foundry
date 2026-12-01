import io

import pytest

from embedding_drift.ingest import ingest
from embedding_drift.report import compare
from embedding_drift.summary import Moments, Summary


def test_moments_merge_matches_single_pass():
    left, right, full = Moments(), Moments(), Moments()
    for value in [1.0, 2.0, 5.0, 8.0]:
        full.add(value)
    for value in [1.0, 2.0]:
        left.add(value)
    for value in [5.0, 8.0]:
        right.add(value)
    left.merge(right)
    assert left.count == full.count
    assert left.mean == pytest.approx(full.mean)
    assert left.variance == pytest.approx(full.variance)


def test_ingest_rejects_bad_dimensions_nonfinite_and_limits():
    summary = Summary(2)
    with pytest.raises(ValueError, match="expected dimension"):
        ingest(io.StringIO('[1]\n'), summary)
    with pytest.raises(ValueError, match="finite"):
        ingest(io.StringIO('[1,NaN]\n'), summary)
    with pytest.raises(ValueError, match="row limit"):
        ingest(io.StringIO('[1,2]\n[3,4]\n'), summary, max_rows=1)
    with pytest.raises(ValueError, match="byte limit"):
        ingest(io.StringIO('[123,456]\n'), summary, max_line_bytes=3)


def test_shifted_batch_triggers_actionable_diagnostics_deterministically():
    reference, batch = Summary(2, seed=5), Summary(2, seed=5)
    for _ in range(400):
        reference.add([0.0, 0.0])
        batch.add([1.0, 0.0])
    first = compare(reference, batch)
    second = compare(reference, batch)
    assert first == second
    assert first["status"] == "alert"
    assert any(alert["type"] == "dimension_drift" and alert["index"] == 0
               for alert in first["alerts"])
