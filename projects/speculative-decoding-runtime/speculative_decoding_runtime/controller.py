"""Latency- and acceptance-aware bounded draft-length adaptation."""

from __future__ import annotations

import math
from dataclasses import dataclass


@dataclass(frozen=True)
class ControllerConfig:
    minimum: int
    maximum: int
    initial: int
    target_latency_ms: float
    safety_margin: float = 0.1

    def __post_init__(self) -> None:
        lengths = (self.minimum, self.maximum, self.initial)
        if any(isinstance(length, bool) or not isinstance(length, int) for length in lengths):
            raise ValueError("controller lengths must be integers")
        if not 1 <= self.minimum <= self.initial <= self.maximum <= 256:
            raise ValueError("controller lengths must satisfy 1 <= minimum <= initial <= maximum <= 256")
        if isinstance(self.target_latency_ms, bool) or not isinstance(self.target_latency_ms, (int, float)):
            raise ValueError("target_latency_ms must be finite and positive")
        try:
            target_latency_ms = float(self.target_latency_ms)
        except (OverflowError, ValueError) as error:
            raise ValueError("target_latency_ms must be finite and positive") from error
        if not math.isfinite(target_latency_ms) or target_latency_ms <= 0.0:
            raise ValueError("target_latency_ms must be finite and positive")
        if isinstance(self.safety_margin, bool) or not isinstance(self.safety_margin, (int, float)):
            raise ValueError("safety_margin must be finite and in [0, 1)")
        try:
            safety_margin = float(self.safety_margin)
        except (OverflowError, ValueError) as error:
            raise ValueError("safety_margin must be finite and in [0, 1)") from error
        if not math.isfinite(safety_margin) or not 0.0 <= safety_margin < 1.0:
            raise ValueError("safety_margin must be finite and in [0, 1)")
        object.__setattr__(self, "target_latency_ms", target_latency_ms)
        object.__setattr__(self, "safety_margin", safety_margin)


class DraftLengthController:
    """EWMA controller with fixed safety thresholds and bounded updates."""

    _ALPHA = 0.2

    def __init__(self, config: ControllerConfig) -> None:
        self.config = config
        self.length = config.initial
        self.acceptance_estimate: float | None = None
        self.latency_estimate_ms: float | None = None

    def observe(self, accepted: int, proposed: int, latency_ms: float) -> int:
        if isinstance(accepted, bool) or not isinstance(accepted, int):
            raise ValueError("accepted must be an integer")
        if isinstance(proposed, bool) or not isinstance(proposed, int):
            raise ValueError("proposed must be an integer")
        if not 1 <= proposed <= 256 or not 0 <= accepted <= proposed:
            raise ValueError("counts must satisfy 1 <= proposed <= 256 and 0 <= accepted <= proposed")
        if isinstance(latency_ms, bool) or not isinstance(latency_ms, (int, float)):
            raise ValueError("latency_ms must be finite and nonnegative")
        try:
            latency_ms = float(latency_ms)
        except (OverflowError, ValueError) as error:
            raise ValueError("latency_ms must be finite and nonnegative") from error
        if not math.isfinite(latency_ms) or latency_ms < 0.0:
            raise ValueError("latency_ms must be finite and nonnegative")

        observed_acceptance = accepted / proposed
        if self.acceptance_estimate is None:
            self.acceptance_estimate = observed_acceptance
            self.latency_estimate_ms = latency_ms
        else:
            self.acceptance_estimate = (
                (1.0 - self._ALPHA) * self.acceptance_estimate + self._ALPHA * observed_acceptance
            )
            assert self.latency_estimate_ms is not None
            self.latency_estimate_ms = (
                (1.0 - self._ALPHA) * self.latency_estimate_ms + self._ALPHA * latency_ms
            )

        assert self.latency_estimate_ms is not None
        latency_high = self.config.target_latency_ms * (1.0 + self.config.safety_margin)
        latency_low = self.config.target_latency_ms * (1.0 - self.config.safety_margin)
        if self.acceptance_estimate < 0.25 or self.latency_estimate_ms > latency_high:
            self.length = max(self.config.minimum, math.floor(self.length * 0.8))
        elif self.acceptance_estimate >= 0.75 and self.latency_estimate_ms < latency_low:
            increased = max(self.length + 1, math.ceil(self.length * 1.2))
            self.length = min(self.config.maximum, increased)
        return self.length
