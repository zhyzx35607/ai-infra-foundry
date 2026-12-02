"""Token-aware conversation selection with explicit, replayable decisions."""

from __future__ import annotations

from dataclasses import dataclass
import math
import re
from typing import Any, Mapping, Sequence


class PlanningError(ValueError):
    """Invalid input or impossible mandatory-content budget."""


@dataclass(frozen=True)
class Segment:
    id: str
    text: str
    turn: int
    role: str = "user"
    pinned: bool = False
    mandatory: bool = False
    priority: int = 0
    token_cost: int | None = None
    summary: str | None = None


@dataclass(frozen=True)
class PlannerPolicy:
    context_tokens: int
    recency_turns: int = 0
    whole_turns: bool = True
    overflow: str = "error"  # error or retain_mandatory
    fallback_chars_per_token: float = 4.0


@dataclass(frozen=True)
class Plan:
    context_tokens: int
    estimated_tokens: int
    overflow_tokens: int
    retained: tuple[str, ...]
    omitted: tuple[str, ...]
    decisions: tuple[dict[str, Any], ...]

    def to_dict(self) -> dict[str, Any]:
        return {
            "context_tokens": self.context_tokens,
            "estimated_tokens": self.estimated_tokens,
            "overflow_tokens": self.overflow_tokens,
            "retained_segment_ids": list(self.retained),
            "omitted_segment_ids": list(self.omitted),
            "decisions": list(self.decisions),
        }


def fallback_cost(text: str, chars_per_token: float = 4.0) -> int:
    """Conservative, deterministic fallback: ceil(chars / ratio), minimum one."""
    if not math.isfinite(chars_per_token) or chars_per_token <= 0:
        raise PlanningError("fallback_chars_per_token must be a positive finite number")
    return max(1, math.ceil(len(text) / chars_per_token))


def _validate(segments: Sequence[Segment], policy: PlannerPolicy) -> None:
    if policy.context_tokens < 0:
        raise PlanningError("context_tokens must be non-negative")
    if policy.recency_turns < 0:
        raise PlanningError("recency_turns must be non-negative")
    if policy.overflow not in {"error", "retain_mandatory"}:
        raise PlanningError("overflow must be 'error' or 'retain_mandatory'")
    if len({s.id for s in segments}) != len(segments):
        raise PlanningError("segment IDs must be unique")
    for s in segments:
        if not s.id or not isinstance(s.id, str):
            raise PlanningError("segment IDs must be non-empty strings")
        if s.turn < 0 or s.priority < 0:
            raise PlanningError(f"segment {s.id}: turn and priority must be non-negative")
        if s.token_cost is not None and (not isinstance(s.token_cost, int) or s.token_cost < 0):
            raise PlanningError(f"segment {s.id}: token_cost must be a non-negative integer")


def plan_conversation(
    segments: Sequence[Segment], policy: PlannerPolicy,
    token_costs: Mapping[str, int] | None = None,
) -> Plan:
    """Select segments by mandatory, pinned, recent, then priority tiers.

    Explicit ``token_costs`` override per-segment costs, which override the
    deterministic character estimate. Decisions and IDs retain input order.
    Whole-turn mode makes an admission atomic across every segment in a turn.
    """
    _validate(segments, policy)
    costs: dict[str, int] = {}
    summary_costs: dict[str, int] = {}
    for s in segments:
        value = (token_costs or {}).get(s.id, s.token_cost)
        if value is None:
            value = fallback_cost(s.text, policy.fallback_chars_per_token)
        if not isinstance(value, int) or value < 0:
            raise PlanningError(f"segment {s.id}: token cost must be a non-negative integer")
        costs[s.id] = value
        if s.summary is not None:
            summary_costs[s.id] = (token_costs or {}).get(f"{s.id}:summary", fallback_cost(s.summary, policy.fallback_chars_per_token))

    max_turn = max((s.turn for s in segments), default=-1)
    recent_turns = set(range(max(0, max_turn - policy.recency_turns + 1), max_turn + 1)) if policy.recency_turns else set()
    groups: dict[str, list[Segment]] = {}
    for s in segments:
        key = f"turn:{s.turn}" if policy.whole_turns else f"segment:{s.id}"
        groups.setdefault(key, []).append(s)

    # Each atomic group gets its strongest tier; stable ties prefer newer turns,
    # greater summed priority, then original appearance.
    indexed = {s.id: i for i, s in enumerate(segments)}
    group_info = []
    for key, members in groups.items():
        required = any(s.mandatory or s.role == "system" for s in members)
        pinned = any(s.pinned for s in members)
        recent = any(s.turn in recent_turns for s in members)
        tier = 0 if required else 1 if pinned else 2 if recent else 3
        group_info.append((key, members, tier, max(s.turn for s in members), sum(s.priority for s in members), min(indexed[s.id] for s in members)))
    group_info.sort(key=lambda x: (x[2], -x[3], -x[4], x[5]))

    mandatory_groups = [g for g in group_info if g[2] == 0]
    mandatory_cost = sum(costs[s.id] for _, members, *_ in mandatory_groups for s in members)
    if mandatory_cost > policy.context_tokens and policy.overflow == "error":
        raise PlanningError(f"mandatory content costs {mandatory_cost} tokens, exceeding context budget {policy.context_tokens}")

    included: set[str] = set()
    reasons: dict[str, str] = {}
    effective_costs = dict(costs)
    used = 0
    for _, members, tier, _, _, _ in group_info:
        group_cost = sum(costs[s.id] for s in members)
        required = tier == 0
        if required and mandatory_cost > policy.context_tokens:
            admit, reason = True, "mandatory_overflow_retained"
        elif required:
            admit, reason = True, "mandatory"
        elif used + group_cost <= policy.context_tokens:
            admit = True
            reason = "pinned" if tier == 1 else "within_recency_window" if tier == 2 else "priority_fit"
        else:
            summarizable = all(s.summary is not None for s in members)
            compact_cost = sum(summary_costs[s.id] for s in members) if summarizable else group_cost
            if summarizable and used + compact_cost <= policy.context_tokens:
                admit, reason = True, "summarized_to_fit"
                for s in members:
                    effective_costs[s.id] = summary_costs[s.id]
            else:
                admit, reason = False, "budget_exceeded"
        if admit:
            included.update(s.id for s in members)
            used += sum(effective_costs[s.id] for s in members)
            for s in members:
                reasons[s.id] = reason
        else:
            for s in members:
                reasons[s.id] = reason

    retained = tuple(s.id for s in segments if s.id in included)
    omitted = tuple(s.id for s in segments if s.id not in included)
    decisions = tuple({
        "segment_id": s.id,
        "estimated_tokens": effective_costs[s.id] if s.id in included else costs[s.id],
        "original_estimated_tokens": costs[s.id],
        "retained": s.id in included,
        "reason": reasons[s.id],
        "summary_available": s.summary is not None,
        "action": "summary" if reasons[s.id] == "summarized_to_fit" else "retain" if s.id in included else "omit",
    } for s in segments)
    return Plan(policy.context_tokens, used, max(0, used - policy.context_tokens), retained, omitted, decisions)


def segments_from_json(data: Any, max_segments: int = 1000, max_text_chars: int = 1_000_000) -> tuple[list[Segment], PlannerPolicy, dict[str, int]]:
    if not isinstance(data, dict) or not isinstance(data.get("segments"), list):
        raise PlanningError("input must be an object with a segments array")
    raw = data["segments"]
    if len(raw) > max_segments:
        raise PlanningError(f"segments exceeds limit of {max_segments}")
    segments = []
    table: dict[str, int] = {}
    for i, item in enumerate(raw):
        if not isinstance(item, dict):
            raise PlanningError(f"segments[{i}] must be an object")
        text = item.get("text", "")
        if not isinstance(text, str) or len(text) > max_text_chars:
            raise PlanningError(f"segments[{i}].text must be a string no longer than {max_text_chars} characters")
        try:
            segment = Segment(
                id=item["id"], text=text, turn=item.get("turn", i), role=item.get("role", "user"),
                pinned=item.get("pinned", False), mandatory=item.get("mandatory", False),
                priority=item.get("priority", 0), token_cost=item.get("tokens"), summary=item.get("summary"),
            )
        except (KeyError, TypeError) as exc:
            raise PlanningError(f"segments[{i}] requires an id and valid fields") from exc
        if not isinstance(segment.role, str) or not all(isinstance(v, bool) for v in (segment.pinned, segment.mandatory)):
            raise PlanningError(f"segments[{i}] has invalid role or flags")
        segments.append(segment)
    for key, val in data.get("token_costs", {}).items():
        table[key] = val
    try:
        policy = PlannerPolicy(
            context_tokens=data["context_tokens"], recency_turns=data.get("recency_turns", 0),
            whole_turns=data.get("whole_turns", True), overflow=data.get("overflow", "error"),
            fallback_chars_per_token=data.get("fallback_chars_per_token", 4.0),
        )
    except KeyError as exc:
        raise PlanningError("context_tokens is required") from exc
    if not isinstance(policy.whole_turns, bool):
        raise PlanningError("whole_turns must be boolean")
    return segments, policy, table
