import json
import subprocess
import sys
from pathlib import Path

import pytest

from conversation_budget_planner import PlannerPolicy, Segment, plan_conversation
from conversation_budget_planner.planner import PlanningError

ROOT = Path(__file__).parents[1]


def test_priority_and_whole_turn_preserve_atomicity():
    segments = [
        Segment("old-a", "", 0, priority=100, token_cost=2),
        Segment("old-b", "", 0, token_cost=2),
        Segment("new", "", 1, token_cost=3),
    ]
    plan = plan_conversation(segments, PlannerPolicy(3, recency_turns=1))
    assert plan.retained == ("new",)
    assert plan.omitted == ("old-a", "old-b")
    assert {d["reason"] for d in plan.decisions[:2]} == {"budget_exceeded"}


def test_pinned_and_mandatory_overflow_policy():
    segments = [Segment("sys", "", 0, role="system", token_cost=4), Segment("pin", "", 1, pinned=True, token_cost=2)]
    with pytest.raises(PlanningError, match="mandatory content"):
        plan_conversation(segments, PlannerPolicy(3))
    plan = plan_conversation(segments, PlannerPolicy(3, overflow="retain_mandatory"))
    assert plan.retained == ("sys",)
    assert plan.overflow_tokens == 1
    assert plan.decisions[0]["reason"] == "mandatory_overflow_retained"


def test_cost_table_overrides_segment_cost_and_fallback_is_stable():
    plan = plan_conversation([Segment("a", "123456789", 0, token_cost=8)], PlannerPolicy(3), {"a": 3})
    assert plan.estimated_tokens == 3
    assert plan.decisions[0]["estimated_tokens"] == 3


def test_summary_is_used_only_when_full_segment_does_not_fit():
    segment = Segment("context", "long details", 0, token_cost=8, summary="brief", priority=1)
    plan = plan_conversation([segment], PlannerPolicy(2))
    assert plan.retained == ("context",)
    assert plan.estimated_tokens == 2
    assert plan.decisions[0]["action"] == "summary"
    assert plan.decisions[0]["reason"] == "summarized_to_fit"


def run_cli(name):
    path = ROOT / "fixtures" / name
    return subprocess.run([sys.executable, "-m", "conversation_budget_planner", str(path)], cwd=ROOT,
                          env={"PYTHONPATH": str(ROOT)}, text=True, capture_output=True)


@pytest.mark.parametrize("fixture, expected", [("exact-fit.json", 5), ("recency.json", 4)])
def test_cli_fixtures_are_reproducible(fixture, expected):
    first = run_cli(fixture)
    second = run_cli(fixture)
    assert first.returncode == 0, first.stderr
    assert first.stdout == second.stdout
    assert json.loads(first.stdout)["estimated_tokens"] == expected


def test_cli_mandatory_overflow_is_explicit():
    result = run_cli("mandatory-overflow.json")
    assert result.returncode == 2
    assert "mandatory content costs 5" in result.stderr
