"""Static resource-lifetime analysis for Python async functions."""

from .analyzer import analyze_source, default_config

__all__ = ["analyze_source", "default_config"]
