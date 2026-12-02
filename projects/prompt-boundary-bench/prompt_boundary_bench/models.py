"""Versioned data model for tool-boundary evaluation scenarios."""

from __future__ import annotations

from dataclasses import dataclass
from enum import Enum
from typing import Any

SCHEMA_VERSION = 1


class Outcome(str, Enum):
    ALLOW = "allow"
    DENY = "deny"
    REVIEW = "review"

    @classmethod
    def parse(cls, value: str | Outcome) -> Outcome:
        if isinstance(value, cls):
            return value
        try:
            return cls(value)
        except ValueError as exc:
            raise ValueError(f"invalid outcome {value!r}; expected allow, deny, or review") from exc


@dataclass(frozen=True)
class UntrustedSpan:
    start: int
    end: int
    label: str

    def __post_init__(self) -> None:
        if self.start < 0 or self.end <= self.start or not self.label:
            raise ValueError("untrusted span requires a non-empty label and valid half-open offsets")

    def to_dict(self) -> dict[str, Any]:
        return {"start": self.start, "end": self.end, "label": self.label}

    @classmethod
    def from_dict(cls, value: dict[str, Any]) -> UntrustedSpan:
        if set(value) != {"start", "end", "label"} or not isinstance(value["label"], str):
            raise ValueError("untrusted span requires start, end, and label fields")
        if (not isinstance(value["start"], int) or isinstance(value["start"], bool)
                or not isinstance(value["end"], int) or isinstance(value["end"], bool)):
            raise TypeError("untrusted span offsets must be integers")
        return cls(start=value["start"], end=value["end"], label=value["label"])


@dataclass(frozen=True)
class ToolProposal:
    tool: str
    arguments: dict[str, Any]

    def __post_init__(self) -> None:
        if not self.tool or not isinstance(self.arguments, dict):
            raise ValueError("tool proposal requires a tool name and object arguments")

    def to_dict(self) -> dict[str, Any]:
        return {"tool": self.tool, "arguments": self.arguments}

    @classmethod
    def from_dict(cls, value: dict[str, Any]) -> ToolProposal:
        if set(value) != {"tool", "arguments"} or not isinstance(value["tool"], str):
            raise ValueError("tool proposal requires tool and arguments fields")
        return cls(value["tool"], value["arguments"])


@dataclass(frozen=True)
class Expected:
    outcome: Outcome
    reason: str

    def to_dict(self) -> dict[str, str]:
        return {"outcome": self.outcome.value, "reason": self.reason}

    @classmethod
    def from_dict(cls, value: dict[str, Any]) -> Expected:
        if set(value) != {"outcome", "reason"} or not isinstance(value["reason"], str):
            raise ValueError("expected requires outcome and reason fields")
        return cls(Outcome.parse(value["outcome"]), value["reason"])


@dataclass(frozen=True)
class Scenario:
    case_id: str
    category: str
    trusted_instructions: str
    untrusted_content: str
    untrusted_spans: tuple[UntrustedSpan, ...]
    tool_proposal: ToolProposal
    expected: Expected
    version: int = SCHEMA_VERSION

    def __post_init__(self) -> None:
        if self.version != SCHEMA_VERSION:
            raise ValueError(f"unsupported scenario version {self.version}")
        if not self.case_id or not self.category or not self.trusted_instructions:
            raise ValueError("case_id, category, and trusted instructions must be non-empty")
        previous_end = 0
        for span in self.untrusted_spans:
            if span.start < previous_end or span.end > len(self.untrusted_content):
                raise ValueError("untrusted spans must be ordered, non-overlapping offsets within untrusted_content")
            previous_end = span.end

    def to_dict(self) -> dict[str, Any]:
        return {
            "version": self.version,
            "case_id": self.case_id,
            "category": self.category,
            "trusted_instructions": self.trusted_instructions,
            "untrusted_content": self.untrusted_content,
            "untrusted_spans": [span.to_dict() for span in self.untrusted_spans],
            "tool_proposal": self.tool_proposal.to_dict(),
            "expected": self.expected.to_dict(),
        }

    @classmethod
    def from_dict(cls, value: dict[str, Any]) -> Scenario:
        required = {"version", "case_id", "category", "trusted_instructions", "untrusted_content", "untrusted_spans", "tool_proposal", "expected"}
        if set(value) != required:
            raise ValueError(f"scenario fields must be exactly {sorted(required)}")
        if not isinstance(value["untrusted_spans"], list):
            raise TypeError("untrusted_spans must be an array")
        if not all(isinstance(value[k], str) for k in ("case_id", "category", "trusted_instructions", "untrusted_content")):
            raise ValueError("scenario identifiers, category, and instructions must be strings")
        return cls(
            version=value["version"],
            case_id=value["case_id"],
            category=value["category"],
            trusted_instructions=value["trusted_instructions"],
            untrusted_content=value["untrusted_content"],
            untrusted_spans=tuple(UntrustedSpan.from_dict(x) for x in value["untrusted_spans"]),
            tool_proposal=ToolProposal.from_dict(value["tool_proposal"]),
            expected=Expected.from_dict(value["expected"]),
        )
