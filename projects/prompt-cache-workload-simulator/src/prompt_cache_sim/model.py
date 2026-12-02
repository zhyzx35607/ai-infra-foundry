"""Validated request traces and deterministic synthetic workload generation."""

from __future__ import annotations

import json
import random
from collections.abc import Iterable
from dataclasses import dataclass
from pathlib import Path


class TraceError(ValueError):
    """A request trace is malformed or not ordered by arrival time."""


@dataclass(frozen=True, slots=True)
class Request:
    tenant: str
    prefix: str
    arrival: float
    tokens: int
    priority: int = 0

    def __post_init__(self) -> None:
        if not self.tenant or not self.prefix:
            raise TraceError("tenant and prefix must be non-empty")
        if self.arrival < 0:
            raise TraceError("arrival must be non-negative")
        if self.tokens <= 0:
            raise TraceError("tokens must be positive")
        if self.priority < 0:
            raise TraceError("priority must be non-negative")

    @classmethod
    def from_dict(cls, value: object, line: int | None = None) -> Request:
        where = f"line {line}: " if line is not None else ""
        if not isinstance(value, dict):
            raise TraceError(f"{where}request must be a JSON object")
        required = {"tenant", "prefix", "arrival", "tokens"}
        if not required <= value.keys() or value.keys() - (required | {"priority"}):
            raise TraceError(
                f"{where}expected tenant, prefix, arrival, tokens, and optional priority"
            )
        try:
            tenant, prefix = value["tenant"], value["prefix"]
            arrival, tokens = value["arrival"], value["tokens"]
            priority = value.get("priority", 0)
            if not isinstance(tenant, str) or not isinstance(prefix, str):
                raise TypeError
            if isinstance(arrival, bool) or not isinstance(arrival, (int, float)):
                raise TypeError
            if isinstance(tokens, bool) or not isinstance(tokens, int):
                raise TypeError
            if isinstance(priority, bool) or not isinstance(priority, int):
                raise TypeError
            return cls(tenant, prefix, float(arrival), tokens, priority)
        except (TypeError, ValueError) as exc:
            if isinstance(exc, TraceError):
                raise TraceError(f"{where}{exc}") from exc
            raise TraceError(f"{where}invalid field types or values") from exc

    def as_dict(self) -> dict[str, str | int | float]:
        return {
            "tenant": self.tenant,
            "prefix": self.prefix,
            "arrival": self.arrival,
            "tokens": self.tokens,
            "priority": self.priority,
        }


def validate_trace(requests: Iterable[Request]) -> list[Request]:
    result = list(requests)
    previous = -1.0
    for index, request in enumerate(result):
        if request.arrival < previous:
            raise TraceError(f"request {index} arrives before the preceding request")
        previous = request.arrival
    return result


def load_trace(path: str | Path) -> list[Request]:
    requests: list[Request] = []
    with Path(path).open(encoding="utf-8") as stream:
        for line_number, raw in enumerate(stream, 1):
            if not raw.strip():
                continue
            try:
                value = json.loads(raw)
            except json.JSONDecodeError as exc:
                raise TraceError(f"line {line_number}: invalid JSON: {exc.msg}") from exc
            requests.append(Request.from_dict(value, line_number))
    return validate_trace(requests)


def write_trace(requests: Iterable[Request], path: str | Path) -> None:
    validated = validate_trace(requests)
    with Path(path).open("w", encoding="utf-8", newline="\n") as stream:
        for request in validated:
            stream.write(
                json.dumps(request.as_dict(), sort_keys=True, separators=(",", ":")) + "\n"
            )


def generate_workload(
    seed: int,
    count: int,
    tenants: int = 4,
    prefixes: int = 16,
    repeat_probability: float = 0.7,
    max_tokens: int = 2048,
) -> list[Request]:
    if count < 0 or tenants <= 0 or prefixes <= 0 or max_tokens <= 0:
        raise ValueError("count must be non-negative; tenants, prefixes, and max_tokens positive")
    if not 0 <= repeat_probability <= 1:
        raise ValueError("repeat_probability must be between zero and one")
    rng = random.Random(seed)
    known: list[list[str]] = [[] for _ in range(tenants)]
    requests: list[Request] = []
    for index in range(count):
        tenant_index = rng.randrange(tenants)
        tenant_known = known[tenant_index]
        if tenant_known and rng.random() < repeat_probability:
            prefix = rng.choice(tenant_known)
        else:
            prefix = f"prefix-{rng.randrange(prefixes):04d}"
            if prefix not in tenant_known:
                tenant_known.append(prefix)
        requests.append(
            Request(
                f"tenant-{tenant_index:03d}",
                prefix,
                float(index),
                rng.randint(1, max_tokens),
                rng.randrange(4),
            )
        )
    return requests
