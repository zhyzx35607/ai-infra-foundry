"""Bounded, read-only Git history and diff interaction analysis."""

from __future__ import annotations

import json
import re
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Any


class AnalysisError(RuntimeError):
    """The repository could not be analyzed safely."""


@dataclass(frozen=True)
class Limits:
    commits: int = 500
    files: int = 5000
    diff_bytes: int = 8_000_000
    adjacency: int = 2


_HUNK_HEADER = re.compile(r"^@@\s+-(\d+(?:,\d+)?)\s+\+(\d+(?:,\d+)?)\s+@@")


def _git(repo: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess[bytes]:
    try:
        result = subprocess.run(
            ["git", "-C", str(repo), *args],
            capture_output=True,
            check=False,
            timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise AnalysisError(f"git command failed: {exc}") from exc
    if check and result.returncode:
        message = result.stderr.decode("utf-8", "replace").strip()
        raise AnalysisError(message or "git command failed")
    return result


def _paths(repo: Path, base: str, revision: str, limits: Limits) -> list[dict[str, Any]]:
    result = _git(repo, "diff", "--name-status", "-z", "-M", base, revision)
    fields = result.stdout.decode("utf-8", "surrogateescape").split("\0")
    entries: list[dict[str, Any]] = []
    index = 0
    while index < len(fields):
        if not fields[index]:
            index += 1
            continue
        status = fields[index]
        index += 1
        if status.startswith(("R", "C")):
            if index + 1 >= len(fields):
                break
            old_path, new_path = fields[index:index + 2]
            index += 2
            entries.append({"status": status, "old_path": old_path, "path": new_path})
        else:
            if index >= len(fields):
                break
            path = fields[index]
            index += 1
            entries.append({"status": status, "path": path})
        if len(entries) > limits.files:
            raise AnalysisError(f"file limit exceeded ({limits.files})")
    if len(result.stdout) > limits.diff_bytes:
        raise AnalysisError(f"diff byte limit exceeded ({limits.diff_bytes})")
    return entries


def _hunks(repo: Path, base: str, revision: str, path: str, limits: Limits) -> list[dict[str, int]]:
    result = _git(repo, "diff", "--no-ext-diff", "--unified=0", "-M",
                  base, revision, "--", path)
    # Comparing each side to the common ancestor puts hunk locations in the
    # same coordinate space, which makes cross-branch overlap meaningful.
    if len(result.stdout) > limits.diff_bytes:
        raise AnalysisError(f"diff byte limit exceeded ({limits.diff_bytes})")
    hunks: list[dict[str, int]] = []
    for line in result.stdout.decode("utf-8", "replace").splitlines():
        match = _HUNK_HEADER.match(line)
        if match:
            old_start, old_count = _range(match.group(1))
            new_start, new_count = _range(match.group(2))
            hunks.append({"old_start": old_start, "old_count": old_count,
                          "new_start": new_start, "new_count": new_count})
    return hunks


def _range(value: str) -> tuple[int, int]:
    start, separator, count = value.partition(",")
    return int(start), int(count) if separator else 1


def _old_line_span(hunk: dict[str, int]) -> tuple[int, int]:
    """Return the zero-based half-open old-file span for a unified-diff hunk."""
    start = hunk["old_start"]
    count = hunk["old_count"]
    # Keep an insertion as a point at its old-file boundary. Treating it as
    # occupying a neighboring line creates false overlaps with disjoint edits.
    point = start if count == 0 else start - 1
    return point, point + count


def _changed_paths(repo: Path, base: str, revision: str, limits: Limits) -> list[dict[str, Any]]:
    paths = _paths(repo, base, revision, limits)
    total_bytes = 0
    for item in paths:
        result = _git(repo, "diff", "--no-ext-diff", "--unified=0", "-M",
                      base, revision, "--", item["path"])
        total_bytes += len(result.stdout)
        if total_bytes > limits.diff_bytes:
            raise AnalysisError(f"diff byte limit exceeded ({limits.diff_bytes})")
        item["hunks"] = _parse_hunks(result.stdout)
    return paths


def _parse_hunks(data: bytes) -> list[dict[str, int]]:
    hunks: list[dict[str, int]] = []
    for line in data.decode("utf-8", "replace").splitlines():
        match = _HUNK_HEADER.match(line)
        if match:
            old_start, old_count = _range(match.group(1))
            new_start, new_count = _range(match.group(2))
            hunks.append({"old_start": old_start, "old_count": old_count,
                          "new_start": new_start, "new_count": new_count})
    return hunks


def _commit(repo: Path, base: str, revision: str, limits: Limits) -> dict[str, Any]:
    raw = _git(repo, "show", "-s", "--format=%H%x00%P%x00%s", revision).stdout
    fields = raw.decode("utf-8", "replace").rstrip("\n").split("\0")
    if len(fields) < 3:
        raise AnalysisError(f"cannot read commit metadata for {revision}")
    # Keep per-commit history details scoped to that commit. Risk matching
    # below separately compares cumulative changes from the merge base.
    commit_base = fields[1].split()[0] if fields[1] else base
    paths = _paths(repo, commit_base, fields[0], limits)
    total_bytes = 0
    for item in paths:
        result = _git(repo, "diff", "--no-ext-diff", "--unified=0", "-M",
                      commit_base, fields[0], "--", item["path"])
        total_bytes += len(result.stdout)
        if total_bytes > limits.diff_bytes:
            raise AnalysisError(f"diff byte limit exceeded ({limits.diff_bytes})")
        item["hunks"] = _parse_hunks(result.stdout)
    return {"hash": fields[0], "parents": fields[1].split() if fields[1] else [],
            "subject": fields[2], "paths": paths}


def analyze(repo: str | Path, branch: str, upstream: str, limits: Limits | None = None) -> dict[str, Any]:
    """Compare commits since merge base on branch and upstream, without changing the repo."""
    bounds = limits or Limits()
    root = Path(repo).resolve()
    top = _git(root, "rev-parse", "--show-toplevel").stdout.decode().strip()
    root = Path(top)
    for ref in (branch, upstream):
        _git(root, "rev-parse", "--verify", f"{ref}^{{commit}}")
    shallow = _git(root, "rev-parse", "--is-shallow-repository").stdout.strip() == b"true"
    base_result = _git(root, "merge-base", branch, upstream, check=False)
    if base_result.returncode:
        return {"schema_version": 1, "repository": str(root), "branch": branch,
                "upstream": upstream, "merge_base": None, "shallow": shallow,
                "complete": False, "limitations": ["No merge base is available; ranges cannot be compared.",
                *(["Repository is shallow, so reachable history may be incomplete."] if shallow else [])],
                "summary": {"risk_groups": 0, "high": 0, "possible": 0, "interactions": 0,
                            "uncertainty": {"heuristic": True, "shallow_history": shallow,
                                            "binary_files_analyzed": False,
                                            "semantic_interactions_analyzed": False}},
                "branch_commits": [], "upstream_commits": [], "risks": []}
    base = base_result.stdout.decode().strip()
    ranges: dict[str, list[dict[str, Any]]] = {}
    for key, ref in (("branch", branch), ("upstream", upstream)):
        ids = _git(root, "rev-list", "--reverse", f"--max-count={bounds.commits + 1}",
                   f"{base}..{ref}").stdout.decode().splitlines()
        if len(ids) > bounds.commits:
            raise AnalysisError(f"commit limit exceeded ({bounds.commits}) for {key} range")
        ranges[key] = [_commit(root, base, oid, bounds) for oid in ids]
    risks: list[dict[str, Any]] = []
    branch_changes = _changed_paths(root, base, branch, bounds)
    upstream_changes = _changed_paths(root, base, upstream, bounds)
    for own_path in branch_changes:
        matches: list[dict[str, Any]] = []
        own_names = {name for name in (own_path["path"], own_path.get("old_path")) if name}
        own_commit = next((commit for commit in reversed(ranges["branch"])
                           if any(own_names & {name for name in (path["path"], path.get("old_path"))
                                               if name} for path in commit["paths"])), None)
        for other_path in upstream_changes:
            other_names = {name for name in (other_path["path"], other_path.get("old_path")) if name}
            if not (own_names & other_names):
                continue
            other_commit = next((commit for commit in reversed(ranges["upstream"])
                                 if any(other_names & {name for name in (path["path"], path.get("old_path"))
                                                       if name} for path in commit["paths"])), None)
            comparisons: list[dict[str, Any]] = []
            for a in own_path["hunks"]:
                for b in other_path["hunks"]:
                    a0, a1 = _old_line_span(a)
                    b0, b1 = _old_line_span(b)
                    overlap = _spans_interact(a0, a1, b0, b1)
                    distance = _span_distance(a0, a1, b0, b1)
                    if overlap:
                        relation = "overlap"
                    elif 0 < distance <= bounds.adjacency:
                        relation = "adjacent"
                    else:
                        continue
                    comparisons.append({"branch_hunk": a, "upstream_hunk": b,
                                        "relation": relation, "line_distance": distance})
            reasons = []
            if any(x["relation"] == "overlap" for x in comparisons):
                reasons.append("Changed old-line ranges overlap")
            if any(x["relation"] == "adjacent" for x in comparisons):
                reasons.append("Changed ranges are within the configured adjacency window")
            if own_path.get("old_path") in other_names or other_path.get("old_path") in own_names:
                reasons.append("Rename-aware path identity matched")
            matches.append({"upstream_commit": other_commit["hash"] if other_commit else upstream,
                            "upstream_path": other_path["path"],
                            "reasons": reasons, "hunk_interactions": comparisons})
        if matches and any(m["hunk_interactions"] or m["reasons"] for m in matches):
            risks.append({"branch_commit": own_commit["hash"] if own_commit else branch,
                          "branch_subject": own_commit["subject"] if own_commit else branch,
                          "path": own_path["path"],
                          "matches": matches,
                          "risk": "high" if any(h["relation"] == "overlap" for m in matches
                                                 for h in m["hunk_interactions"]) else "possible"})

    limitations = ["Risk is heuristic evidence, not a prediction that Git will conflict.",
                   "Hunk analysis uses zero-context diffs and common ancestor line numbers.",
                   "Binary files and submodule content are not analyzed.",
                   "Path identity uses Git rename detection; copy detection and semantic code interactions are not inferred."]
    if shallow:
        limitations.append("Repository is shallow, so reachable history may be incomplete.")
    summary = {"risk_groups": len(risks),
               "high": sum(risk["risk"] == "high" for risk in risks),
               "possible": sum(risk["risk"] == "possible" for risk in risks),
               "interactions": sum(len(match["hunk_interactions"])
                                   for risk in risks for match in risk["matches"]),
               "uncertainty": {"heuristic": True, "shallow_history": shallow,
                               "binary_files_analyzed": False,
                               "semantic_interactions_analyzed": False}}
    return {"schema_version": 1, "repository": str(root), "branch": branch, "upstream": upstream,
            "merge_base": base, "shallow": shallow, "complete": not shallow,
            "limitations": limitations, "summary": summary, "branch_commits": ranges["branch"],
            "upstream_commits": ranges["upstream"], "risks": risks}


def dumps(report: dict[str, Any]) -> str:
    """Serialize with deterministic key ordering and indentation."""
    return json.dumps(report, ensure_ascii=True, sort_keys=True, indent=2) + "\n"


def _spans_interact(a0: int, a1: int, b0: int, b1: int) -> bool:
    a_point, b_point = a0 == a1, b0 == b1
    if a_point and b_point:
        return a0 == b0
    if a_point:
        return b0 <= a0 <= b1
    if b_point:
        return a0 <= b0 <= a1
    return a0 < b1 and b0 < a1


def _span_distance(a0: int, a1: int, b0: int, b1: int) -> int:
    if a1 < b0:
        return b0 - a1
    if b1 < a0:
        return a0 - b1
    return 0
