"""Bounded, non-executing bytecode analysis."""

from .analyzer import analyze
from .parser import AuditError, parse_document

__all__ = ["AuditError", "analyze", "parse_document"]
