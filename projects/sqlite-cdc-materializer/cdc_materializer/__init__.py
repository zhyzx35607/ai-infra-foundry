"""Transactional SQLite materializer for versioned JSONL CDC records."""

from .engine import (
    CDCError,
    Engine,
    GapError,
    ProtocolError,
    ReplayConflictError,
    StagingLimitError,
    TransactionStateError,
    ValidationError,
)

__all__ = [
    "CDCError",
    "Engine",
    "GapError",
    "ProtocolError",
    "ReplayConflictError",
    "StagingLimitError",
    "TransactionStateError",
    "ValidationError",
]
