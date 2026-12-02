"""Risk analysis for a documented subset of PostgreSQL DDL."""

from .planner import analyze, parse_ddl

__all__ = ["analyze", "parse_ddl"]
