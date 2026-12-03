"""Bounded-memory safetensors slice execution primitives."""

from .format import DTYPES, DType, TensorInfo
from .ops import ReductionResult, iter_cast_chunks, iter_values, reduce_slice
from .plan import SlicePlan, StreamStats, iter_slice_chunks, plan_slice
from .reader import MappedSafetensors
from .writer import write_safetensors_atomic, write_safetensors_stream_atomic

__all__ = [
    "DTYPES",
    "DType",
    "MappedSafetensors",
    "ReductionResult",
    "SlicePlan",
    "StreamStats",
    "TensorInfo",
    "iter_cast_chunks",
    "iter_slice_chunks",
    "iter_values",
    "plan_slice",
    "reduce_slice",
    "write_safetensors_atomic",
    "write_safetensors_stream_atomic",
]
