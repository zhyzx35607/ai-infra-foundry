"""Static analysis of database effects and transaction boundaries."""

from .analyzer import Config, analyze_source, scan_paths

__all__ = ["Config", "analyze_source", "scan_paths"]
