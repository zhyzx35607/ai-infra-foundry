"""Source compatibility classification for extracted symbols."""

from __future__ import annotations

from .model import Finding, Symbol
from .types import is_subtype


def compare(before: dict[str, Symbol], after: dict[str, Symbol]) -> list[Finding]:
    findings: list[Finding] = []
    for name in sorted(before.keys() | after.keys()):
        old, new = before.get(name), after.get(name)
        if old is None:
            continue
        if new is None:
            findings.append(Finding(name, "symbol_removed", "breaking", "Public symbol was removed", old.location.file if old.location else None, old.location.line if old.location else None))
            continue
        loc = new.location or old.location
        file, line = (loc.file, loc.line) if loc else (None, None)
        if old.overloads and len(new.overloads) < len(old.overloads):
            findings.append(Finding(name, "overload_removed", "breaking", f"Overload count decreased from {len(old.overloads)} to {len(new.overloads)}", file, line))
        old_params = {p.name: p for p in old.parameters}
        new_params = {p.name: p for p in new.parameters}
        for pname in sorted(old_params.keys() - new_params.keys()):
            findings.append(Finding(name, "parameter_removed", "breaking", f"Parameter {pname} was removed", file, line))
        for pname in sorted(new_params.keys() - old_params.keys()):
            p = new_params[pname]
            severity = "breaking" if p.default is None else "compatible"
            findings.append(Finding(name, "parameter_added", severity, f"Parameter {pname} was added", file, line))
        for pname in sorted(old_params.keys() & new_params.keys()):
            oldp, newp = old_params[pname], new_params[pname]
            if oldp.kind != newp.kind:
                findings.append(Finding(name, "parameter_kind_changed", "breaking", f"Parameter {pname} changed from {oldp.kind} to {newp.kind}", file, line))
            if oldp.default != newp.default:
                findings.append(Finding(name, "default_changed", "breaking", f"Default for {pname} changed from {oldp.default!r} to {newp.default!r}", file, line))
            relation = is_subtype(oldp.annotation, newp.annotation)
            if oldp.annotation != newp.annotation and relation is not True:
                findings.append(Finding(name, "parameter_narrowed", "breaking", f"Parameter {pname} changed from {oldp.annotation} to {newp.annotation}", file, line))
        relation = is_subtype(new.returns, old.returns)
        if old.returns != new.returns and relation is not True:
            findings.append(Finding(name, "return_widened", "breaking", f"Return type changed from {old.returns} to {new.returns}", file, line))
    return findings
