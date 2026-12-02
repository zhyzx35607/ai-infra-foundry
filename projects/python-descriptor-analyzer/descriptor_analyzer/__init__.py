"""Static analysis of Python descriptor and attribute lookup."""

from .analyzer import analyze_source, scan_paths

__all__ = ["analyze_source", "scan_paths"]
