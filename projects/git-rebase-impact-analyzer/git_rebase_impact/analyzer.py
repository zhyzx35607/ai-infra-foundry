"""Bounded, read-only Git history and diff interaction analysis."""

from __future__ import annotations

import json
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


def _paths(repo: Path, revision: str, limits: Limits) -> list[dict[str, Any]]:
    result = _git(repo, "diff-tree", "--root", "-r", "-M", "--no-commit-id",
                  "--name-status", "-z", revision)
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
    return entries


def _hunks(repo: Path, revision: str, path: str, limits: Limits) -> list[dict[str, int]]:
    result = _git(repo, "diff", "--no-ext-diff", "--unified=0", "-M",
                  f"{revision}^", revision, "--", path, check=False)
    if result.returncode:
        result = _git(repo, "show", "--root", "--format=", "--no-ext-diff",
                      "--unified=0", "-M", revision, "--", path)
    if len(result.stdout) > limits.diff_bytes:
        raise AnalysisError(f"diff byte limit exceeded ({limits.diff_bytes})")
    hunks: list[dict[str, int]] = []
    for line in result.stdout.decode("utf-8", "replace").splitlines():
        if not line.startswith("@@ "):
            continue
        try:
            old, new = line.split("@@", 2)[1].strip().split()[:2]
            old_start, old_count = _range(old)
            new_start, new_count = _range(new)
            hunks.append({"old_start": old_start, "old_count": old_count,
                          "new_start": new_start, "new_count": new_count})
        except (ValueError, IndexError):
            continue
    return hunks


def _range(value: str) -> tuple[int, int]:
    number = value[1:]
    if "," in number:
        start, count = number.split(",", 1)
        return int(start), int(count)
    return int(number), 1


def _commit(repo: Path, revision: str, limits: Limits) -> dict[str, Any]:
    raw = _git(repo, "show", "-s", "--format=%H%x00%P%x00%s", revision).stdout
    fields = raw.decode("utf-8", "replace").rstrip("\n").split("\0")
    if len(fields) < 3:
        raise AnalysisError(f"cannot read commit metadata for {revision}")
    paths = _paths(repo, fields[0], limits)
    for item in paths:
        item["hunks"] = _hunks(repo, fields[0], item["path"], limits)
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
                "branch_commits": [], "upstream_commits": [], "risks": []}
    base = base_result.stdout.decode().strip()
    ranges: dict[str, list[dict[str, Any]]] = {}
    for key, ref in (("branch", branch), ("upstream", upstream)):
        ids = _git(root, "rev-list", "--reverse", f"{base}..{ref}").stdout.decode().splitlines()
        if len(ids) > bounds.commits:
            raise AnalysisError(f"commit limit exceeded ({bounds.commits}) for {key} range")
        ranges[key] = [_commit(root, oid, bounds) for oid in ids]
    risks: list[dict[str, Any]] = []
    for own in ranges["branch"]:
        for own_path in own["paths"]:
            matches: list[dict[str, Any]] = []
            own_names = {name for name in (own_path["path"], own_path.get("old_path"))
                         if name is not None}
            for other in ranges["upstream"]:
                for other_path in other["paths"]:
                    other_names = {name for name in (other_path["path"], other_path.get("old_path"))
                                   if name is not None}
                    if not (own_names & other_names):
                        continue
                    comparisons: list[dict[str, Any]] = []
                    for a in own_path["hunks"]:
                        for b in other_path["hunks"]:
                            a0, a1 = a["old_start"], a["old_start"] + max(a["old_count"], 1) - 1
                            b0, b1 = b["old_start"], b["old_start"] + max(b["old_count"], 1) - 1
                            distance = max(b0 - a1 - 1, a0 - b1 - 1, 0)
                            if distance == 0:
                                comparisons.append({"branch_hunk": a, "upstream_hunk": b,
                                                    "relation": "overlap",
                                                    "line_distance": distance})
                            elif min(abs(a0 - b0), abs(a1 - b1)) <= bounds.adjacency:
                                comparisons.append({"branch_hunk": a, "upstream_hunk": b,
                                                    "relation": "adjacent",
                                                    "line_distance": distance})
                    reasons = []
                    if any(x["relation"] == "overlap" for x in comparisons):
                        reasons.append("Changed old-line ranges overlap")
                    if any(x["relation"] == "adjacent" for x in comparisons):
                        reasons.append("Changed ranges are within the configured adjacency window")
                    if not comparisons:
                        reasons.append("Both sides changed the same path, but parsed hunks do not overlap")
                    if own_path.get("old_path") in other_names or other_path.get("old_path") in own_names:
                        reasons.append("Rename-aware path identity matched")
                    matches.append({"upstream_commit": other["hash"], "upstream_path": other_path["path"],
                                    "reasons": reasons, "hunk_interactions": comparisons})
            if matches:
                risks.append({"branch_commit": own["hash"], "branch_subject": own["subject"],
                              "path": own_path["path"], "matches": matches,
                              "risk": "high" if any(m["hunk_interactions"] and any(
                                  h["relation"] == "overlap" for h in m["hunk_interactions"])
                                  for m in matches) else "possible"})
    limitations = ["Risk is heuristic evidence, not a prediction that Git will conflict.",
                   "Hunk analysis uses zero-context diffs and common ancestor line numbers.",
                   "Binary files and submodule content are not analyzed."]
    if shallow:
        limitations.append("Repository is shallow, so reachable history may be incomplete.")
    return {"schema_version": 1, "repository": str(root), "branch": branch, "upstream": upstream,
            "merge_base": base, "shallow": shallow, "complete": not shallow,
            "limitations": limitations, "branch_commits": ranges["branch"],
            "upstream_commits": ranges["upstream"], "risks": risks}


def dumps(report: dict[str, Any]) -> str:
    """Serialize with deterministic key ordering and indentation."""
    return json.dumps(report, ensure_ascii=True, sort_keys=True, indent=2) + "\n"
