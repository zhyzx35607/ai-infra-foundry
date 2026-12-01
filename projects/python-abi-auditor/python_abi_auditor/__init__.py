"""Static, non-executing Python wheel ABI inspection."""

from .audit import AuditLimits, audit_wheel

__all__ = ["AuditLimits", "audit_wheel"]
