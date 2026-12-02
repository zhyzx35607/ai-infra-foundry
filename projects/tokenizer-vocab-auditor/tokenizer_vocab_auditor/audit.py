"""Semantic comparison of two validated tokenizer revisions."""

from __future__ import annotations

from typing import Any


def _finding(category: str, severity: str, message: str, **details: Any) -> dict[str, Any]:
    return {"category": category, "severity": severity, "message": message, **details}


def _normalization_signature(document: dict[str, Any]) -> tuple[Any, ...] | None:
    settings = document.get("normalization")
    if not isinstance(settings, dict):
        return None
    required = ("unicode_form", "lowercase", "strip_accents")
    if any(key not in settings for key in required):
        return None
    return tuple(settings[key] for key in required)


def audit(old: dict[str, Any], new: dict[str, Any], old_label: str = "old", new_label: str = "new") -> dict[str, Any]:
    """Return a deterministic compatibility report for validated documents."""
    old_tokens = {entry["token"]: entry["id"] for entry in old["tokens"]}
    new_tokens = {entry["token"]: entry["id"] for entry in new["tokens"]}
    old_ids = {token_id: token for token, token_id in old_tokens.items()}
    new_ids = {token_id: token for token, token_id in new_tokens.items()}
    findings: list[dict[str, Any]] = []

    for token in sorted(old_tokens.keys() & new_tokens.keys()):
        before, after = old_tokens[token], new_tokens[token]
        if before != after:
            findings.append(_finding("id_reassignment", "breaking", "Token ID changed", token=token,
                                     old_id=before, new_id=after))
    for token in sorted(old_tokens.keys() - new_tokens.keys()):
        findings.append(_finding("token_removed", "breaking", "Token was removed", token=token,
                                 old_id=old_tokens[token]))
    for token in sorted(new_tokens.keys() - old_tokens.keys()):
        findings.append(_finding("token_added", "warning", "Token was added", token=token,
                                 new_id=new_tokens[token]))
    for token_id in sorted(old_ids.keys() & new_ids.keys()):
        before, after = old_ids[token_id], new_ids[token_id]
        if before != after:
            findings.append(_finding("id_reassignment", "breaking", "Token ID now names a different token",
                                     token_id=token_id, old_token=before, new_token=after))

    old_merges = {(entry["left"], entry["right"]): entry["rank"]
                  for entry in old.get("merges", [])}
    new_merges = {(entry["left"], entry["right"]): entry["rank"]
                  for entry in new.get("merges", [])}
    for pair in sorted(old_merges.keys() & new_merges.keys()):
        before, after = old_merges[pair], new_merges[pair]
        if before != after:
            findings.append(_finding("merge_rank_changed", "warning", "Merge priority changed",
                                     left=pair[0], right=pair[1], old_rank=before, new_rank=after))
    for pair in sorted(old_merges.keys() - new_merges.keys()):
        findings.append(_finding("merge_removed", "warning", "Merge rule was removed",
                                 left=pair[0], right=pair[1], old_rank=old_merges[pair]))
    for pair in sorted(new_merges.keys() - old_merges.keys()):
        findings.append(_finding("merge_added", "warning", "Merge rule was added",
                                 left=pair[0], right=pair[1], new_rank=new_merges[pair]))

    old_norm, new_norm = _normalization_signature(old), _normalization_signature(new)
    if old_norm is None or new_norm is None:
        findings.append(_finding("normalization_unknown", "indeterminate",
                                 "Normalization compatibility cannot be established",
                                 old_declared=old_norm is not None, new_declared=new_norm is not None))
    elif old_norm != new_norm:
        findings.append(_finding("normalization_changed", "breaking", "Normalization settings changed",
                                 old=dict(zip(("unicode_form", "lowercase", "strip_accents"), old_norm)),
                                 new=dict(zip(("unicode_form", "lowercase", "strip_accents"), new_norm))))

    old_special = old.get("special_tokens")
    new_special = new.get("special_tokens")
    if old_special is None or new_special is None:
        findings.append(_finding("special_tokens_unknown", "indeterminate",
                                 "Special-token compatibility cannot be established",
                                 old_declared=old_special is not None, new_declared=new_special is not None))
    elif old_special != new_special:
        roles = sorted(set(old_special) | set(new_special))
        changed = [role for role in roles if old_special.get(role) != new_special.get(role)]
        findings.append(_finding("special_tokens_changed", "breaking", "Special-token mappings changed",
                                 roles=changed, old={role: old_special.get(role) for role in changed},
                                 new={role: new_special.get(role) for role in changed}))

    findings.sort(key=lambda item: (item["category"], item.get("token", ""),
                                    item.get("token_id", -1), item.get("left", ""),
                                    item.get("right", ""), item["message"]))
    severities = {finding["severity"] for finding in findings}
    compatibility = "breaking" if "breaking" in severities else (
        "indeterminate" if "indeterminate" in severities else (
            "warning" if "warning" in severities else "compatible"))
    return {"old_revision": old_label, "new_revision": new_label,
            "compatibility": compatibility, "findings": findings}
