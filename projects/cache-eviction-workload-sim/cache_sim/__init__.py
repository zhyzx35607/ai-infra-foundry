"""Deterministic cache eviction workload simulator."""

from .model import TraceEvent, validate_trace
from .simulator import simulate

__all__ = ["TraceEvent", "simulate", "validate_trace"]
