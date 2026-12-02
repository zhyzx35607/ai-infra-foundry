import json

import pytest

from prompt_cache_sim.model import Request, TraceError, generate_workload, load_trace, write_trace
from prompt_cache_sim.simulator import Policy, policy_sweep, simulate


def test_trace_validation_round_trip_and_seeded_workload(tmp_path):
    requests = [Request("a", "x", 0, 10), Request("a", "x", 1, 10, 2)]
    path = tmp_path / "trace.jsonl"
    write_trace(requests, path)
    assert load_trace(path) == requests
    assert generate_workload(41, 50) == generate_workload(41, 50)
    path.write_text(json.dumps({"tenant": "a", "prefix": "x", "arrival": 2, "tokens": 0}))
    with pytest.raises(TraceError):
        load_trace(path)


def test_repeat_hit_tenant_isolation_capacity_and_expiration():
    trace = [
        Request("a", "shared", 0, 6),
        Request("a", "shared", 1, 6),
        Request("b", "shared", 1.5, 6),
        Request("a", "shared", 2, 6),
        Request("b", "shared", 4, 6),
    ]
    result = simulate(trace, 6, Policy("ttl", eviction="ttl", ttl=2))
    assert (result.hits, result.misses) == (1, 4)
    assert result.tenants["b"].hits == 0
    assert result.expirations == 1
    assert result.peak_occupancy_tokens <= 6
    assert result.final_occupancy_tokens <= 6
    assert result.saved_prefill_tokens == 6


def test_sweep_is_stable_and_lru_repeated_prefix_improves_hit_rate():
    trace = [Request("tenant", "hot", float(i), 8) for i in range(6)]
    results = [simulate(trace, 8, policy).as_dict() for policy in policy_sweep()]
    assert results == [simulate(trace, 8, policy).as_dict() for policy in policy_sweep()]
    assert results[0]["hit_rate"] == pytest.approx(5 / 6)
    assert all(row["peak_occupancy_tokens"] <= 8 for row in results)


def test_priority_admission_rejects_low_priority_without_corrupting_capacity():
    trace = [
        Request("a", "low", 0, 4, 0),
        Request("a", "high", 1, 4, 2),
        Request("a", "high", 2, 4, 2),
    ]
    result = simulate(trace, 4, Policy("priority", admission="priority", min_priority=2))
    assert result.admission_rejections == 1
    assert result.hits == 1
    assert result.final_occupancy_tokens == 4
