"""Deterministic vocabulary and merge consistency checks."""

from __future__ import annotations

import json
from collections import defaultdict
from typing import Any

from .reader import Assets, Merge

SEVERITY_ORDER = {"error": 0, "warning": 1, "info": 2}


def _finding(
    code: str, severity: str, asset: str, message: str, index: int | None = None, **details: Any
) -> dict[str, Any]:
    result: dict[str, Any] = {
        "code": code,
        "severity": severity,
        "asset": asset,
        "message": message,
    }
    if index is not None:
        result["index"] = index
    result.update(details)
    return result


def _finding_sort_key(finding: dict[str, Any]) -> tuple[Any, ...]:
    details = json.dumps(finding, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return (
        SEVERITY_ORDER.get(finding["severity"], 9),
        finding["code"],
        finding["asset"],
        finding.get("index", -1),
        details,
    )


def audit_assets(assets: Assets) -> dict[str, Any]:
    """Return a stable report containing all structural and semantic findings."""
    findings = list(assets.findings)
    token_strings = {token.text for token in assets.tokens}

    producers: dict[str, list[Merge]] = defaultdict(list)
    for merge in assets.merges:
        producers[merge.result].append(merge)

    base_tokens = token_strings - set(producers)
    earliest_producer = {
        token: min(merge.rank for merge in producing_merges)
        for token, producing_merges in producers.items()
    }
    reachable_outputs: dict[str, int] = {}
    for merge in sorted(assets.merges, key=lambda item: (item.rank, item.index)):
        if merge.left not in token_strings:
            findings.append(
                _finding(
                    "MERGE_LEFT_UNKNOWN",
                    "error",
                    "merges",
                    "left operand is absent from vocabulary",
                    merge.index,
                    left=merge.left,
                    rank=merge.rank,
                )
            )
        if merge.right not in token_strings:
            findings.append(
                _finding(
                    "MERGE_RIGHT_UNKNOWN",
                    "error",
                    "merges",
                    "right operand is absent from vocabulary",
                    merge.index,
                    right=merge.right,
                    rank=merge.rank,
                )
            )
        if merge.result not in token_strings:
            findings.append(
                _finding(
                    "MERGE_RESULT_UNKNOWN",
                    "error",
                    "merges",
                    "concatenated merge result is absent from vocabulary",
                    merge.index,
                    left=merge.left,
                    right=merge.right,
                    result=merge.result,
                    rank=merge.rank,
                )
            )

        operands_reachable = True
        for side, operand in (("left", merge.left), ("right", merge.right)):
            produced_at = reachable_outputs.get(operand)
            if (
                operand in token_strings
                and operand not in base_tokens
                and (produced_at is None or produced_at >= merge.rank)
            ):
                findings.append(
                    _finding(
                        "MERGE_UNREACHABLE",
                        "error",
                        "merges",
                        "operand has no reachable producer at a lower rank",
                        merge.index,
                        side=side,
                        operand=operand,
                        first_producer_rank=earliest_producer[operand],
                        merge_rank=merge.rank,
                    )
                )
                operands_reachable = False
            elif operand not in token_strings:
                operands_reachable = False

        if (
            operands_reachable
            and merge.result in token_strings
            and merge.result not in reachable_outputs
        ):
            reachable_outputs[merge.result] = merge.rank

    findings.sort(key=_finding_sort_key)
    return _report(assets, findings)


def _report(assets: Assets, findings: list[dict[str, Any]]) -> dict[str, Any]:
    severity_counts = {severity: 0 for severity in SEVERITY_ORDER}
    for finding in findings:
        severity_counts[finding["severity"]] += 1
    return {
        "status": "findings" if findings else "clean",
        "asset_counts": {
            "tokens": assets.token_count,
            "parsed_tokens": len(assets.tokens),
            "merges": assets.merge_count,
            "parsed_merges": len(assets.merges),
            "fixtures": 0,
        },
        "summary": severity_counts,
        "findings": findings,
    }


def input_error_report(
    code: str, message: str, asset: str, index: int | None = None
) -> dict[str, Any]:
    """Construct the same report envelope for failures before assets can be loaded."""
    finding = _finding(code, "error", asset, message, index)
    return {
        "status": "invalid",
        "asset_counts": None,
        "summary": {"error": 1, "warning": 0, "info": 0},
        "findings": [finding],
    }


def add_findings(report: dict[str, Any], extra: list[dict[str, Any]]) -> dict[str, Any]:
    """Add reference-encoder findings and recalculate the stable report summary."""
    findings = sorted(report["findings"] + extra, key=_finding_sort_key)
    report["findings"] = findings
    severity_counts = {severity: 0 for severity in SEVERITY_ORDER}
    for finding in findings:
        severity_counts[finding["severity"]] += 1
    report["summary"] = severity_counts
    report["status"] = "findings" if findings else "clean"
    return report
