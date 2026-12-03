"""Restart-safe SQLite materialization for a strict Debezium-style subset."""

from .destination import SQLiteDestination
from .engine import IngestError, IngestResult, ingest_jsonl, ingest_path, ingest_records
from .events import CDCEvent, EventNormalizationError, normalize_record

__all__ = [
    "CDCEvent",
    "EventNormalizationError",
    "IngestError",
    "IngestResult",
    "SQLiteDestination",
    "ingest_jsonl",
    "ingest_path",
    "ingest_records",
    "normalize_record",
]
