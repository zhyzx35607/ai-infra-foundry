"""Static, bounded analysis of Python regular-expression call sites."""

from .analyzer import analyze_source

__all__ = ["analyze_source"]
