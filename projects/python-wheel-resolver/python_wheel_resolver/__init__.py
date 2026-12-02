"""Static, deterministic Python wheel resolution."""

from .resolver import ResolutionError, resolve

__all__ = ["ResolutionError", "resolve"]
