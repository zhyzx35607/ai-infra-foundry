"""Bounded-memory analysis of allocation event traces."""

from .analyzer import AnalysisError, Analyzer, AnalyzerConfig, analyze

__all__ = ["AnalysisError", "Analyzer", "AnalyzerConfig", "analyze"]
