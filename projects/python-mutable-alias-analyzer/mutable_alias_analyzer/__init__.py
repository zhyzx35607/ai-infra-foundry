"""Static analysis for mutable value aliases."""

from .analyzer import analyze_paths, analyze_source

__all__ = ["analyze_paths", "analyze_source"]
