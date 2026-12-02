"""Bounded static taint-flow analysis for Python source."""
from .analyzer import analyze_path, analyze_source, load_policy

__all__ = ["analyze_path", "analyze_source", "load_policy"]
