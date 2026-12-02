"""Digest graph construction and consistency checks for model records."""

from __future__ import annotations

import hashlib
import json
import re
from collections import defaultdict
from pathlib import Path
from typing import Any

_DIGEST = re.compile(r"^sha256:[0-9a-f]{64}$")


def canonical_digest(record: dict[str, Any]) -> str:
    """Return the content digest for a JSON record, excluding its declared digest."""
    content = {key: value for key, value in record.items() if key != "digest"}
    encoded = json.dumps(content, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(encoded.encode("utf-8")).hexdigest()


def _finding(code: str, severity: str, path: str, message: str) -> dict[str, str]:
    return {
        "id": f"MLA-{code}",
        "severity": severity,
        "evidence": path,
        "message": message,
    }


def _record_path(record: dict[str, Any], fallback: str) -> str:
    value = record.get("path")
    return value if isinstance(value, str) and value else fallback


def audit(document: dict[str, Any], root: Path | None = None) -> list[dict[str, str]]:
    """Audit a loaded bundle. Evidence paths are stable bundle-relative paths."""
    root = root or Path(".")
    findings: list[dict[str, str]] = []
    cards = document.get("model_cards", [])
    artifacts = document.get("artifacts", [])
    evaluations = document.get("evaluations", [])
    records: dict[str, list[tuple[str, dict[str, Any]]]] = defaultdict(list)

    groups = (("artifacts", artifacts), ("evaluations", evaluations))
    for group_name, group in groups:
        for index, record in enumerate(group):
            fallback = f"{group_name}[{index}]"
            path = _record_path(record, fallback)
            digest = record.get("digest")
            if not isinstance(digest, str) or not _DIGEST.fullmatch(digest):
                findings.append(_finding("INVALID-DIGEST", "error", f"{path}.digest", "Expected a sha256 digest."))
                continue
            records[digest].append((path, record))
            computed = canonical_digest(record)
            if digest != computed:
                findings.append(_finding("CONTENT-DIGEST-MISMATCH", "error", f"{path}.digest", "Declared digest does not match canonical record content."))
    for digest, entries in sorted(records.items()):
        if len(entries) > 1:
            for path, _ in entries:
                findings.append(_finding("DUPLICATE-DIGEST", "error", f"{path}.digest", f"Digest {digest} is declared by multiple records."))

    known = set(records)
    edges: dict[str, list[str]] = defaultdict(list)
    for digest, entries in records.items():
        for path, record in entries:
            for index, parent in enumerate(record.get("inputs", [])):
                parent_digest = parent.get("digest") if isinstance(parent, dict) else parent
                evidence = f"{path}.inputs[{index}]"
                if not isinstance(parent_digest, str) or not _DIGEST.fullmatch(parent_digest):
                    findings.append(_finding("INVALID-REFERENCE", "error", evidence, "Input reference must contain a sha256 digest."))
                elif parent_digest not in known:
                    findings.append(_finding("MISSING-PROVENANCE", "error", evidence, f"No record found for referenced digest {parent_digest}."))
                else:
                    edges[digest].append(parent_digest)

    visiting: set[str] = set()
    visited: set[str] = set()
    cycle_edges: set[tuple[str, str]] = set()

    def visit(node: str) -> None:
        if node in visiting:
            return
        if node in visited:
            return
        visiting.add(node)
        for parent in sorted(edges.get(node, [])):
            if parent in visiting:
                cycle_edges.add((node, parent))
            else:
                visit(parent)
        visiting.remove(node)
        visited.add(node)

    for node in sorted(edges):
        visit(node)
    for child, parent in sorted(cycle_edges):
        path = records[child][0][0]
        findings.append(_finding("PROVENANCE-CYCLE", "error", f"{path}.inputs", f"Lineage cycle includes {child} -> {parent}."))

    for index, card in enumerate(cards):
        card_path = _record_path(card, f"model_cards[{index}]")
        artifact_digest = card.get("artifact_digest")
        artifact_entries = records.get(artifact_digest, [])
        if not artifact_entries or not any(item.get("kind") == "model" for _, item in artifact_entries):
            findings.append(_finding("MISSING-MODEL-ARTIFACT", "error", f"{card_path}.artifact_digest", "Model card does not link to a model artifact."))
            continue
        artifact = next(item for _, item in artifact_entries if item.get("kind") == "model")
        artifact_path = _record_path(artifact, "artifacts")
        for field in ("framework", "license", "dataset"):
            declared = card.get(field)
            actual = artifact.get(field)
            if declared != actual:
                findings.append(_finding(f"{field.upper()}-MISMATCH", "error", f"{card_path}.{field}", f"Model card declares {declared!r}, linked artifact declares {actual!r} at {artifact_path}.{field}."))
        card_evaluations = card.get("evaluations", [])
        for eval_index, evaluation_ref in enumerate(card_evaluations):
            eval_digest = evaluation_ref.get("digest") if isinstance(evaluation_ref, dict) else evaluation_ref
            evidence = f"{card_path}.evaluations[{eval_index}]"
            matching = [item for _, item in records.get(eval_digest, []) if item in evaluations]
            if not matching:
                findings.append(_finding("MISSING-EVALUATION", "error", evidence, "Model card references no evaluation record."))
                continue
            evaluation = matching[0]
            for field in ("dataset", "metrics"):
                if field in evaluation_ref and evaluation_ref[field] != evaluation.get(field):
                    findings.append(_finding(f"EVALUATION-{field.upper()}-MISMATCH", "error", f"{evidence}.{field}", f"Card reference and evaluation record disagree on {field}."))
    findings.sort(key=lambda item: (item["evidence"], item["id"], item["message"]))
    return findings
