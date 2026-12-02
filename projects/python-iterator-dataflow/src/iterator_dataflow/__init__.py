"""Static analysis for bounded Python iterator pipelines."""

from .analyzer import Analyzer, AnalysisLimits, analyze

__all__ = ["Analyzer", "AnalysisLimits", "analyze"]
