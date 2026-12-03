"""Token-aware conversation selection with explicit, reproducible decisions."""

from __future__ import annotations

from dataclasses import dataclass
import math
from typing import Any, Mapping, Sequence


class PlanningError(ValueError):
    """Invalid planner input or a mandatory-content budget overflow."""


@dataclass(frozen=True)
class Segment:
    """One independently costed conversation segment."""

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
    """Selection behavior for a bounded context."""

    context_tokens: int
    recency_turns: int = 0
    whole_turns: bool = True
    overflow: str = "error"
    fallback_chars_per_token: float = 4.0


@dataclass(frozen=True)
class Plan:
    """An ordered selection and the accounting behind every decision."""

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
    """Estimate deterministically as ceil(character count / ratio), minimum one."""
    if not isinstance(text, str):
        raise PlanningError("segment text must be a string")
    if isinstance(chars_per_token, bool) or not isinstance(chars_per_token, (int, float)):
        raise PlanningError("fallback_chars_per_token must be a positive finite number")
    if isinstance(chars_per_token, int):
        if chars_per_token <= 0:
            raise PlanningError("fallback_chars_per_token must be a positive finite number")
        return max(1, (len(text) + chars_per_token - 1) // chars_per_token)
    if not math.isfinite(chars_per_token) or chars_per_token <= 0:
        raise PlanningError("fallback_chars_per_token must be a positive finite number")
    numerator, denominator = chars_per_token.as_integer_ratio()
    return max(1, (len(text) * denominator + numerator - 1) // numerator)


def _validate(segments: Sequence[Segment], policy: PlannerPolicy) -> None:
    if not isinstance(policy, PlannerPolicy):
        raise PlanningError("policy must be a PlannerPolicy")
    if isinstance(policy.context_tokens, bool) or not isinstance(policy.context_tokens, int) or policy.context_tokens < 0:
        raise PlanningError("context_tokens must be a non-negative integer")
    if isinstance(policy.recency_turns, bool) or not isinstance(policy.recency_turns, int) or policy.recency_turns < 0:
        raise PlanningError("recency_turns must be a non-negative integer")
    if not isinstance(policy.whole_turns, bool):
        raise PlanningError("whole_turns must be boolean")
    if not isinstance(policy.overflow, str) or policy.overflow not in {"error", "retain_mandatory"}:
        raise PlanningError("overflow must be 'error' or 'retain_mandatory'")
    # Validate this even when every segment has a supplied cost so invalid policy
    # values behave consistently regardless of which input happens to need fallback.
    fallback_cost("", policy.fallback_chars_per_token)
    if not isinstance(segments, Sequence) or isinstance(segments, (str, bytes, bytearray)):
        raise PlanningError("segments must be a sequence of Segment values")
    ids: set[str] = set()
    for segment in segments:
        if not isinstance(segment, Segment):
            raise PlanningError("segments must contain only Segment values")
        if not isinstance(segment.id, str) or not segment.id:
            raise PlanningError("segment IDs must be non-empty strings")
        if segment.id in ids:
            raise PlanningError("segment IDs must be unique")
        ids.add(segment.id)
        if not isinstance(segment.text, str):
            raise PlanningError(f"segment {segment.id}: text must be a string")
        if isinstance(segment.turn, bool) or not isinstance(segment.turn, int) or segment.turn < 0:
            raise PlanningError(f"segment {segment.id}: turn must be a non-negative integer")
        if not isinstance(segment.role, str) or not segment.role:
            raise PlanningError(f"segment {segment.id}: role must be a non-empty string")
        if not isinstance(segment.pinned, bool) or not isinstance(segment.mandatory, bool):
            raise PlanningError(f"segment {segment.id}: pinned and mandatory must be booleans")
        if isinstance(segment.priority, bool) or not isinstance(segment.priority, int) or segment.priority < 0:
            raise PlanningError(f"segment {segment.id}: priority must be a non-negative integer")
        if segment.token_cost is not None and (
            isinstance(segment.token_cost, bool)
            or not isinstance(segment.token_cost, int)
            or segment.token_cost < 0
        ):
            raise PlanningError(f"segment {segment.id}: token_cost must be a non-negative integer")
        if segment.summary is not None and not isinstance(segment.summary, str):
            raise PlanningError(f"segment {segment.id}: summary must be a string")


def _cost_table_values(
    segments: Sequence[Segment], token_costs: Mapping[str, int] | None,
) -> dict[str, int]:
    if token_costs is None:
        return {}
    if not isinstance(token_costs, Mapping):
        raise PlanningError("token_costs must be a mapping")
    valid_keys = {segment.id for segment in segments}
    valid_keys.update(f"{segment.id}:summary" for segment in segments if segment.summary is not None)
    result: dict[str, int] = {}
    for key, value in token_costs.items():
        if not isinstance(key, str) or key not in valid_keys:
            raise PlanningError(f"token_costs contains unknown segment key {key!r}")
        if isinstance(value, bool) or not isinstance(value, int) or value < 0:
            raise PlanningError(f"token_costs[{key!r}] must be a non-negative integer")
        result[key] = value
    return result


def plan_conversation(
    segments: Sequence[Segment],
    policy: PlannerPolicy,
    token_costs: Mapping[str, int] | None = None,
) -> Plan:
    """Select content by mandatory, pinned, recent, then priority tiers.

    Costs supplied in ``token_costs`` override per-segment ``token_cost`` values,
    which override the deterministic character estimate. Summary costs use the
    key ``<segment-id>:summary``. With whole-turn mode enabled, all segments in a
    turn are admitted or omitted together. A summary is used only when the full
    atomic group does not fit and every member supplies one.
    """
    _validate(segments, policy)
    table = _cost_table_values(segments, token_costs)
    costs: dict[str, int] = {}
    summary_costs: dict[str, int] = {}
    for segment in segments:
        value = table.get(segment.id, segment.token_cost)
        costs[segment.id] = fallback_cost(segment.text, policy.fallback_chars_per_token) if value is None else value
        if segment.summary is not None:
            summary_costs[segment.id] = table.get(
                f"{segment.id}:summary",
                fallback_cost(segment.summary, policy.fallback_chars_per_token),
            )

    turns = sorted({segment.turn for segment in segments})
    recent_turns = set(turns[-policy.recency_turns:]) if policy.recency_turns else set()
    groups: dict[tuple[str, int | str], list[Segment]] = {}
    for segment in segments:
        key = ("turn", segment.turn) if policy.whole_turns else ("segment", segment.id)
        groups.setdefault(key, []).append(segment)

    indexed = {segment.id: position for position, segment in enumerate(segments)}
    group_info = []
    for key, members in groups.items():
        required = any(member.mandatory or member.role == "system" for member in members)
        pinned = any(member.pinned for member in members)
        recent = any(member.turn in recent_turns for member in members)
        tier = 0 if required else 1 if pinned else 2 if recent else 3
        group_info.append((
            key,
            members,
            tier,
            max(member.turn for member in members),
            sum(member.priority for member in members),
            min(indexed[member.id] for member in members),
        ))
    group_info.sort(key=lambda group: (group[2], -group[3], -group[4], group[5]))

    mandatory_cost = sum(
        costs[member.id]
        for _, members, tier, *_ in group_info
        if tier == 0
        for member in members
    )
    if mandatory_cost > policy.context_tokens and policy.overflow == "error":
        raise PlanningError(
            f"mandatory content costs {mandatory_cost} tokens, exceeding context budget {policy.context_tokens}"
        )

    included: set[str] = set()
    reasons: dict[str, str] = {}
    actions: dict[str, str] = {}
    effective_costs = dict(costs)
    used = 0
    for _, members, tier, _, _, _ in group_info:
        group_cost = sum(costs[member.id] for member in members)
        required = tier == 0
        if required and mandatory_cost > policy.context_tokens:
            admit, reason = True, "mandatory_overflow_retained"
        elif required:
            admit, reason = True, "mandatory"
        elif used + group_cost <= policy.context_tokens:
            admit = True
            reason = "pinned" if tier == 1 else "within_recency_window" if tier == 2 else "priority_fit"
        else:
            summarizable = all(member.summary is not None for member in members)
            compact_cost = sum(summary_costs[member.id] for member in members) if summarizable else group_cost
            if summarizable and used + compact_cost <= policy.context_tokens:
                admit, reason = True, "summarized_to_fit"
                for member in members:
                    effective_costs[member.id] = summary_costs[member.id]
                    actions[member.id] = "summary"
            else:
                admit, reason = False, "budget_exceeded"
        for member in members:
            reasons[member.id] = reason
            if admit:
                included.add(member.id)
                actions.setdefault(member.id, "retain")
            else:
                actions[member.id] = "omit"
        if admit:
            used += sum(effective_costs[member.id] for member in members)

    retained = tuple(segment.id for segment in segments if segment.id in included)
    omitted = tuple(segment.id for segment in segments if segment.id not in included)
    decisions = tuple(
        {
            "segment_id": segment.id,
            "estimated_tokens": effective_costs[segment.id] if segment.id in included else costs[segment.id],
            "original_estimated_tokens": costs[segment.id],
            "retained": segment.id in included,
            "reason": reasons[segment.id],
            "summary_available": segment.summary is not None,
            "action": actions[segment.id],
            "selected_text": (
                segment.summary if actions[segment.id] == "summary"
                else segment.text if segment.id in included
                else None
            ),
        }
        for segment in segments
    )
    return Plan(
        policy.context_tokens,
        used,
        max(0, used - policy.context_tokens),
        retained,
        omitted,
        decisions,
    )


def segments_from_json(
    data: Any,
    max_segments: int = 1000,
    max_text_chars: int = 1_000_000,
) -> tuple[list[Segment], PlannerPolicy, dict[str, int]]:
    """Parse and bound the CLI input schema."""
    if not isinstance(data, dict) or not isinstance(data.get("segments"), list):
        raise PlanningError("input must be an object with a segments array")
    if isinstance(max_segments, bool) or not isinstance(max_segments, int) or max_segments < 0:
        raise PlanningError("max_segments must be a non-negative integer")
    if isinstance(max_text_chars, bool) or not isinstance(max_text_chars, int) or max_text_chars < 0:
        raise PlanningError("max_text_chars must be a non-negative integer")
    raw_segments = data["segments"]
    if len(raw_segments) > max_segments:
        raise PlanningError(f"segments exceeds limit of {max_segments}")

    segments = []
    for position, item in enumerate(raw_segments):
        if not isinstance(item, dict):
            raise PlanningError(f"segments[{position}] must be an object")
        text = item.get("text", "")
        summary = item.get("summary")
        if not isinstance(text, str) or len(text) > max_text_chars:
            raise PlanningError(
                f"segments[{position}].text must be a string no longer than {max_text_chars} characters"
            )
        if summary is not None and (not isinstance(summary, str) or len(summary) > max_text_chars):
            raise PlanningError(
                f"segments[{position}].summary must be a string no longer than {max_text_chars} characters"
            )
        try:
            segment = Segment(
                id=item["id"],
                text=text,
                turn=item.get("turn", position),
                role=item.get("role", "user"),
                pinned=item.get("pinned", False),
                mandatory=item.get("mandatory", False),
                priority=item.get("priority", 0),
                token_cost=item.get("tokens"),
                summary=summary,
            )
        except (KeyError, TypeError) as exc:
            raise PlanningError(f"segments[{position}] requires an id and valid fields") from exc
        segments.append(segment)

    raw_table = data.get("token_costs", {})
    if not isinstance(raw_table, dict):
        raise PlanningError("token_costs must be an object")
    policy_fields = {
        "context_tokens": data.get("context_tokens"),
        "recency_turns": data.get("recency_turns", 0),
        "whole_turns": data.get("whole_turns", True),
        "overflow": data.get("overflow", "error"),
        "fallback_chars_per_token": data.get("fallback_chars_per_token", 4.0),
    }
    if "context_tokens" not in data:
        raise PlanningError("context_tokens is required")
    policy = PlannerPolicy(**policy_fields)
    _validate(segments, policy)
    _cost_table_values(segments, raw_table)
    return segments, policy, raw_table
