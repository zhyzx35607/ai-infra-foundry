import json
from pathlib import Path

import pytest

from sql_index_advisor.advisor import InputError, advise, load_input

FIXTURE = Path(__file__).parents[1] / "fixtures" / "workload.json"


def test_deterministic_ranking_and_budget_boundary():
    workload = load_input(FIXTURE)
    ample_a = advise(workload, 2_000_000)
    ample_b = advise(workload, 2_000_000)
    assert ample_a == ample_b
    assert ample_a["recommendations"][0]["columns"] == ["customer_id"]
    assert ["customer_id", "created_at"] in [item["columns"] for item in ample_a["recommendations"]]
    assert ample_a["diagnostics"] == [
        {"query_id": "unsupported", "reason": "unsupported WHERE expression"}
    ]
    tight = advise(workload, 100_000)
    assert all(item["size_bytes"] <= 100_000 for item in tight["recommendations"])
    assert any("exceeds storage budget" in item["reason"] for item in tight["rejected"])


def test_join_and_order_candidates_and_prefix():
    result = advise(load_input(FIXTURE), 2_000_000)
    candidates = {(row["table"], tuple(row["columns"])) for row in result["recommendations"]}
    assert ("line_items", ("order_id",)) in candidates
    assert ("orders", ("created_at",)) in candidates


def test_invalid_budget_and_malformed_query():
    with pytest.raises(InputError):
        advise(load_input(FIXTURE), -1)
    workload = load_input(FIXTURE)
    workload["queries"][0]["frequency"] = "often"
    with pytest.raises(InputError):
        advise(workload)


def test_output_serializes():
    assert json.dumps(advise(load_input(FIXTURE), 2_000_000), sort_keys=True)
