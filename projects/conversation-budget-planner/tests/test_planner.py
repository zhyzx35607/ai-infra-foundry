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
    assert plan.decisions[0]["selected_text"] == "brief"


def test_very_large_integer_fallback_ratio_is_deterministic():
    segments = [Segment("large-ratio", "some text", 0)]
    policy = PlannerPolicy(1, fallback_chars_per_token=10**1000)
    first = plan_conversation(segments, policy)
    second = plan_conversation(segments, policy)
    assert first == second
    assert first.estimated_tokens == 1


@pytest.mark.parametrize(
    "policy",
    [
        PlannerPolicy(1, fallback_chars_per_token=float("inf")),
        PlannerPolicy(1, overflow=[]),
    ],
)
def test_invalid_overflow_or_fallback_policy_raises(policy):
    with pytest.raises(PlanningError):
        plan_conversation([], policy)


def test_pinned_then_recent_then_highest_priority_are_selected_in_order():
    segments = [
        Segment("pinned", "", 0, pinned=True, token_cost=2),
        Segment("recent", "", 3, token_cost=2),
        Segment("high-priority", "", 1, priority=9, token_cost=2),
        Segment("low-priority", "", 1, priority=1, token_cost=2),
    ]
    plan = plan_conversation(
        segments,
        PlannerPolicy(6, recency_turns=1, whole_turns=False),
    )
    assert plan.retained == ("pinned", "recent", "high-priority")
    assert plan.omitted == ("low-priority",)
    assert [decision["reason"] for decision in plan.decisions] == [
        "pinned", "within_recency_window", "priority_fit", "budget_exceeded"
    ]


def test_token_table_rejects_negative_summary_cost():
    segment = Segment("context", "long details", 0, token_cost=8, summary="brief")
    with pytest.raises(PlanningError, match="non-negative integer"):
        plan_conversation([segment], PlannerPolicy(2), {"context:summary": -1})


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
    first = run_cli("mandatory-overflow.json")
    second = run_cli("mandatory-overflow.json")
    assert first.returncode == 0, first.stderr
    assert first.stdout == second.stdout
    plan = json.loads(first.stdout)
    assert plan["retained_segment_ids"] == ["system", "developer"]
    assert plan["estimated_tokens"] == 5
    assert plan["overflow_tokens"] == 1
