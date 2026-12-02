"""Trace schema and validation for cache workload simulations."""

from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True, slots=True)
class TraceEvent:
    request_id: int
    timestamp: int
    key: str
    size_bytes: int
    expires_at: int | None = None
    tenant: str = "default"
    phase: str = "default"

    @classmethod
    def from_dict(cls, value: dict[str, Any]) -> "TraceEvent":
        if not isinstance(value, dict):
            raise ValueError("trace event must be a JSON object")
        required = {"request_id", "timestamp", "key", "size_bytes"}
        missing = required - value.keys()
        if missing:
            raise ValueError(f"trace event missing fields: {', '.join(sorted(missing))}")
        unknown = value.keys() - cls.__dataclass_fields__.keys()
        if unknown:
            raise ValueError(f"trace event has unknown fields: {', '.join(sorted(unknown))}")
        event = cls(**{key: value[key] for key in cls.__dataclass_fields__ if key in value})
        event.validate()
        return event

    def validate(self) -> None:
        if type(self.request_id) is not int or self.request_id < 0:
            raise ValueError("request_id must be a non-negative integer")
        if type(self.timestamp) is not int or self.timestamp < 0:
            raise ValueError("timestamp must be a non-negative integer")
        if not isinstance(self.key, str) or not self.key or len(self.key) > 256:
            raise ValueError("key must contain 1 to 256 characters")
        if type(self.size_bytes) is not int or self.size_bytes <= 0:
            raise ValueError("size_bytes must be a positive integer")
        if self.expires_at is not None and (
            type(self.expires_at) is not int or self.expires_at < 0
        ):
            raise ValueError("expires_at must be a non-negative integer or null")
        if not isinstance(self.tenant, str) or not self.tenant or len(self.tenant) > 128:
            raise ValueError("tenant must contain 1 to 128 characters")
        if not isinstance(self.phase, str) or not self.phase or len(self.phase) > 128:
            raise ValueError("phase must contain 1 to 128 characters")


def validate_trace(events: list[TraceEvent], max_events: int = 1_000_000) -> None:
    if len(events) > max_events:
        raise ValueError(f"trace exceeds event limit ({max_events})")
    previous_timestamp = -1
    previous_id = -1
    for event in events:
        event.validate()
        if event.timestamp < previous_timestamp:
            raise ValueError("timestamps must be non-decreasing")
        if event.request_id <= previous_id:
            raise ValueError("request_id values must be strictly increasing")
        previous_timestamp = event.timestamp
        previous_id = event.request_id
