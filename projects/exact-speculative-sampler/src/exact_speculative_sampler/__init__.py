"""Exact speculative-decoding sampling over caller-supplied distributions."""

from .sampler import BatchResult, Distribution, RandomSource, SampleResult, sample_batch

__all__ = ["BatchResult", "Distribution", "RandomSource", "SampleResult", "sample_batch"]
