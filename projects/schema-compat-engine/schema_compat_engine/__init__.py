"""Bounded JSON Schema compatibility analysis."""

from .engine import Analysis, Diagnostic, SchemaError, compare

__all__ = ["Analysis", "Diagnostic", "SchemaError", "compare"]
