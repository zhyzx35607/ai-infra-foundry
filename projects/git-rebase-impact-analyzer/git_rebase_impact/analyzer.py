"""Bounded, read-only Git history and diff interaction analysis."""

from __future__ import annotations

import json
import os
import queue
import re
import subprocess
import threading
import time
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

    def __post_init__(self) -> None:
        if min(self.commits, self.files, self.diff_bytes) < 1 or self.adjacency < 0:
            raise ValueError("limits must be positive and adjacency must be non-negative")


_HUNK_HEADER = re.compile(r"^@@\s+-(\d+(?:,\d+)?)\s+\+(\d+(?:,\d+)?)\s+@@")
_STDERR_LIMIT = 64_000
_COMMAND_TIMEOUT = 30
_COMMAND_OUTPUT_LIMIT = 1_000_000


def _read_pipe(pipe: Any, output_queue: queue.Queue[bytes | None] | None = None) -> bytes:
    """Drain a subprocess pipe, optionally publishing bounded chunks to a queue."""
    captured = bytearray()
    while chunk := pipe.read(64_000):
        if output_queue is not None:
            output_queue.put(chunk)
        else:
            remaining = _STDERR_LIMIT - len(captured)
            if remaining > 0:
                captured.extend(chunk[:remaining])
    if output_queue is not None:
        output_queue.put(None)
    return bytes(captured)


def _git(
    repo: Path,
    *args: str,
    check: bool = True,
    max_stdout_bytes: int = _COMMAND_OUTPUT_LIMIT,
) -> subprocess.CompletedProcess[bytes]:
    """Run Git without lazy-fetching and stop if stdout exceeds its bound."""
    env = dict(os.environ)
    env["GIT_NO_LAZY_FETCH"] = "1"
    env["GIT_OPTIONAL_LOCKS"] = "0"
    try:
        process = subprocess.Popen(
            ["git", "-C", str(repo), *args],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
    except OSError as exc:
        raise AnalysisError(f"git command failed: {exc}") from exc

    assert process.stdout is not None
    assert process.stderr is not None
    stdout_queue: queue.Queue[bytes | None] = queue.Queue(maxsize=1)
    stderr_output: list[bytes] = []
    stdout_reader = threading.Thread(target=_read_pipe, args=(process.stdout, stdout_queue), daemon=True)
    stderr_reader = threading.Thread(
        target=lambda: stderr_output.append(_read_pipe(process.stderr)), daemon=True
    )
    stdout_reader.start()
    stderr_reader.start()

    output = bytearray()
    deadline = time.monotonic() + _COMMAND_TIMEOUT
    stdout_done = False
    while not stdout_done:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            process.kill()
            process.wait()
            while stdout_queue.get() is not None:
                pass
            stdout_reader.join()
            stderr_reader.join()
            raise AnalysisError("git command timed out")
        try:
            chunk = stdout_queue.get(timeout=remaining)
        except queue.Empty as exc:
            process.kill()
            process.wait()
            while stdout_queue.get() is not None:
                pass
            stdout_reader.join()
            stderr_reader.join()
            raise AnalysisError("git command timed out") from exc
        if chunk is None:
            stdout_done = True
        else:
            output.extend(chunk)
            if len(output) > max_stdout_bytes:
                process.kill()
                process.wait()
                while stdout_queue.get() is not None:
                    pass
                stdout_reader.join()
                stderr_reader.join()
                raise AnalysisError(f"git output limit exceeded ({max_stdout_bytes} bytes)")

    try:
        return_code = process.wait(timeout=max(0.0, deadline - time.monotonic()))
    except subprocess.TimeoutExpired as exc:
        process.kill()
        process.wait()
        stdout_reader.join()
        stderr_reader.join()
        raise AnalysisError("git command timed out") from exc
    stdout_reader.join()
    stderr_reader.join()
    stderr = stderr_output[0] if stderr_output else b""
    if check and return_code:
        message = stderr.decode("utf-8", "replace").strip()
        if not message:
            message = f"git command exited with status {return_code}"
        raise AnalysisError(message)
    return subprocess.CompletedProcess(args, return_code, bytes(output), stderr)


class _DiffBudget:
    """Aggregate stdout limit for every diff command in one analysis."""

    def __init__(self, maximum: int) -> None:
        self.maximum = maximum
        self.used = 0
        self.file_entries = 0

    def record_files(self, count: int, maximum: int) -> None:
        self.file_entries += count
        if self.file_entries > maximum:
            raise AnalysisError(f"file limit exceeded ({maximum}) across analyzed ranges")

    def run(self, repo: Path, *args: str) -> subprocess.CompletedProcess[bytes]:
        remaining = self.maximum - self.used
        result = _git(repo, *args, max_stdout_bytes=remaining)
        self.used += len(result.stdout)
        return result


def _range(value: str) -> tuple[int, int]:
    start, separator, count = value.partition(",")
    return int(start), int(count) if separator else 1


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


def _paths(
    repo: Path,
    base: str,
    revision: str,
    limits: Limits,
    budget: _DiffBudget,
) -> list[dict[str, Any]]:
    result = budget.run(repo, "diff", "--no-ext-diff", "--no-textconv", "--name-status",
                        "-z", "-M", base, revision)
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
                raise AnalysisError("Git returned an incomplete rename record")
            old_path, new_path = fields[index:index + 2]
            index += 2
            entries.append({"status": status, "old_path": old_path, "path": new_path})
        else:
            if index >= len(fields):
                raise AnalysisError("Git returned an incomplete path record")
            entries.append({"status": status, "path": fields[index]})
            index += 1
        if len(entries) > limits.files:
            raise AnalysisError(f"file limit exceeded ({limits.files})")
    budget.record_files(len(entries), limits.files)
    return entries


def _pathspec(item: dict[str, Any]) -> list[str]:
    names = [item.get("old_path"), item["path"]]
    return list(dict.fromkeys(name for name in names if name is not None))


def _with_hunks(
    repo: Path,
    base: str,
    revision: str,
    paths: list[dict[str, Any]],
    budget: _DiffBudget,
) -> list[dict[str, Any]]:
    for item in paths:
        result = budget.run(repo, "diff", "--no-ext-diff", "--no-textconv", "--unified=0",
                            "-M", base, revision, "--", *_pathspec(item))
        item["hunks"] = _parse_hunks(result.stdout)
    return paths


def _changed_paths(
    repo: Path,
    base: str,
    revision: str,
    limits: Limits,
    budget: _DiffBudget,
) -> list[dict[str, Any]]:
    paths = _paths(repo, base, revision, limits, budget)
    return _with_hunks(repo, base, revision, paths, budget)


def _commit(
    repo: Path,
    revision: str,
    limits: Limits,
    budget: _DiffBudget,
) -> dict[str, Any]:
    raw = _git(repo, "show", "-s", "--format=%H%x00%P%x00%s", revision).stdout
    fields = raw.decode("utf-8", "replace").rstrip("\n").split("\0")
    if len(fields) < 3:
        raise AnalysisError(f"cannot read commit metadata for {revision}")
    parents = fields[1].split() if fields[1] else []
    commit_base = parents[0] if parents else revision
    paths = _paths(repo, commit_base, fields[0], limits, budget) if parents else []
    return {"hash": fields[0], "parents": parents, "subject": fields[2], "paths": paths}


def _base_path(item: dict[str, Any]) -> str | None:
    if item["status"].startswith(("R", "C")):
        return item["old_path"]
    if item["status"].startswith("A"):
        return None
    return item["path"]


def _path_names(item: dict[str, Any]) -> set[str]:
    return {name for name in (item.get("old_path"), item.get("path")) if name}


def _contributors(
    commits: list[dict[str, Any]],
    path_names: set[str],
) -> list[dict[str, str]]:
    return [
        {"hash": commit["hash"], "subject": commit["subject"]}
        for commit in commits
        if any(path_names & _path_names(path) for path in commit["paths"])
    ]


def _old_line_span(hunk: dict[str, int]) -> tuple[int, int]:
    """Return the zero-based half-open old-file span for a unified-diff hunk."""
    start = hunk["old_start"]
    count = hunk["old_count"]
    point = start if count == 0 else start - 1
    return point, point + count


def _spans_interact(a0: int, a1: int, b0: int, b1: int) -> bool:
    """Return whether the changed old-line ranges overlap in base coordinates."""
    a_point, b_point = a0 == a1, b0 == b1
    if a_point and b_point:
        return a0 == b0
    if a_point:
        return b0 < a0 < b1
    if b_point:
        return a0 < b0 < a1
    return a0 < b1 and b0 < a1


def _span_distance(a0: int, a1: int, b0: int, b1: int) -> int:
    """Return edited-line distance, with touching ranges considered adjacent."""
    if _spans_interact(a0, a1, b0, b1):
        return 0
    a_point, b_point = a0 == a1, b0 == b1
    if a_point and b_point:
        return abs(a0 - b0)
    if a_point:
        if a0 <= b0:
            return b0 - a0 + 1
        return a0 - b1 + 1
    if b_point:
        if b0 <= a0:
            return a0 - b0 + 1
        return b0 - a1 + 1
    if a1 <= b0:
        return b0 - a1 + 1
    return a0 - b1 + 1


def _incomplete_report(
    root: Path,
    branch: str,
    upstream: str,
    shallow: bool,
    reason: str,
) -> dict[str, Any]:
    limitations = [reason]
    if shallow:
        limitations.append("Repository is shallow, so reachable history may be incomplete.")
    return {
        "schema_version": 1,
        "repository": str(root),
        "branch": branch,
        "upstream": upstream,
        "merge_base": None,
        "shallow": shallow,
        "complete": False,
        "limitations": limitations,
        "summary": {
            "risk_groups": 0,
            "high": 0,
            "possible": 0,
            "file_overlap": 0,
            "file_overlaps": 0,
            "interactions": 0,
            "uncertainty": {
                "heuristic": True,
                "shallow_history": shallow,
                "binary_files_analyzed": False,
                "semantic_interactions_analyzed": False,
            },
        },
        "branch_commits": [],
        "upstream_commits": [],
        "file_overlaps": [],
        "risks": [],
    }


def analyze(
    repo: str | Path,
    branch: str,
    upstream: str,
    limits: Limits | None = None,
) -> dict[str, Any]:
    """Compare commits since a unique merge base without changing the repository."""
    bounds = limits or Limits()
    root = Path(repo).resolve()
    root = Path(_git(root, "rev-parse", "--show-toplevel").stdout.decode().strip())
    branch_oid = _git(root, "rev-parse", "--verify", "--end-of-options",
                      f"{branch}^{{commit}}").stdout.decode().strip()
    upstream_oid = _git(root, "rev-parse", "--verify", "--end-of-options",
                        f"{upstream}^{{commit}}").stdout.decode().strip()
    shallow = _git(root, "rev-parse", "--is-shallow-repository").stdout.strip() == b"true"

    bases = _git(root, "merge-base", "--all", branch_oid, upstream_oid, check=False)
    if bases.returncode == 1:
        return _incomplete_report(root, branch, upstream, shallow,
                                  "No merge base is available; ranges cannot be compared.")
    if bases.returncode:
        message = bases.stderr.decode("utf-8", "replace").strip()
        raise AnalysisError(message or "git merge-base failed")
    base_ids = bases.stdout.decode().splitlines()
    if len(base_ids) != 1:
        return _incomplete_report(
            root,
            branch,
            upstream,
            shallow,
            "Multiple merge bases are available; a single line-coordinate base cannot be selected safely.",
        )
    base = base_ids[0]

    diff_budget = _DiffBudget(bounds.diff_bytes)
    ranges: dict[str, list[dict[str, Any]]] = {}
    for key, oid in (("branch", branch_oid), ("upstream", upstream_oid)):
        ids = _git(root, "rev-list", "--reverse", "--topo-order",
                   f"--max-count={bounds.commits + 1}", f"{base}..{oid}").stdout.decode().splitlines()
        if len(ids) > bounds.commits:
            raise AnalysisError(f"commit limit exceeded ({bounds.commits}) for {key} range")
        ranges[key] = [_commit(root, revision, bounds, diff_budget) for revision in ids]

    branch_changes = _changed_paths(root, base, branch_oid, bounds, diff_budget)
    upstream_changes = _changed_paths(root, base, upstream_oid, bounds, diff_budget)
    risks: list[dict[str, Any]] = []
    file_overlaps: list[dict[str, Any]] = []
    interaction_count = 0

    for own_path in branch_changes:
        own_names = _path_names(own_path)
        own_base_path = _base_path(own_path)
        matches: list[dict[str, Any]] = []
        for other_path in upstream_changes:
            other_names = _path_names(other_path)
            shared_name = own_names & other_names
            if not shared_name:
                continue

            other_base_path = _base_path(other_path)
            same_added_path = (
                own_base_path is None
                and other_base_path is None
                and own_path["path"] == other_path["path"]
            )
            same_base_path = own_base_path is not None and own_base_path == other_base_path
            comparable = same_base_path or same_added_path
            reasons = ["Both ranges changed a path with a shared name or identity"]
            if not comparable:
                reasons.append("The shared path name may cause a file-level collision")
            elif own_path["path"] != other_path["path"] or own_path.get("old_path") or other_path.get("old_path"):
                reasons.append("Rename-aware path identity matched")

            comparisons: list[dict[str, Any]] = []
            if comparable:
                for branch_hunk in own_path["hunks"]:
                    for upstream_hunk in other_path["hunks"]:
                        a0, a1 = _old_line_span(branch_hunk)
                        b0, b1 = _old_line_span(upstream_hunk)
                        if _spans_interact(a0, a1, b0, b1):
                            relation = "overlap"
                        else:
                            distance = _span_distance(a0, a1, b0, b1)
                            if distance == 0 or distance > bounds.adjacency:
                                continue
                            relation = "adjacent"
                        distance = _span_distance(a0, a1, b0, b1)
                        comparisons.append({
                            "branch_hunk": branch_hunk,
                            "upstream_hunk": upstream_hunk,
                            "relation": relation,
                            "line_distance": distance,
                        })

            if any(item["relation"] == "overlap" for item in comparisons):
                reasons.append("Changed old-line ranges overlap")
            if any(item["relation"] == "adjacent" for item in comparisons):
                reasons.append("Changed ranges are within the configured adjacency window")
            interaction_count += len(comparisons)
            match = {
                "upstream_path": other_path["path"],
                "upstream_commits": _contributors(ranges["upstream"], other_names),
                "file_overlap": True,
                "reasons": reasons,
                "hunk_interactions": comparisons,
            }
            assessment = (
                "overlap" if any(item["relation"] == "overlap" for item in comparisons)
                else "adjacent" if any(item["relation"] == "adjacent" for item in comparisons)
                else "disjoint" if comparable and own_path["hunks"] and other_path["hunks"]
                else "file-only"
            )
            file_overlaps.append({
                "branch_path": own_path["path"],
                "branch_commits": _contributors(ranges["branch"], own_names),
                "upstream_path": other_path["path"],
                "upstream_commits": _contributors(ranges["upstream"], other_names),
                "shared_names": sorted(shared_name),
                "same_base_path": same_base_path,
                "assessment": assessment,
                "branch_hunks": own_path["hunks"],
                "upstream_hunks": other_path["hunks"],
            })
            if assessment != "disjoint":
                matches.append(match)

        if matches:
            interactions = [
                item
                for match in matches
                for item in match["hunk_interactions"]
            ]
            has_overlap = any(item["relation"] == "overlap" for item in interactions)
            has_adjacent = any(item["relation"] == "adjacent" for item in interactions)
            risk_level = "high" if has_overlap else "possible" if has_adjacent else "file-overlap"
            risks.append({
                "branch_path": own_path["path"],
                "branch_commits": _contributors(ranges["branch"], own_names),
                "matches": matches,
                "risk": risk_level,
            })

    limitations = [
        "Risk is heuristic evidence, not a prediction that Git will conflict.",
        "Hunk analysis uses zero-context diffs and common-ancestor line coordinates.",
        "Binary files and submodule content are not analyzed beyond path overlap.",
        "Path identity uses Git rename detection; copy detection and semantic code interactions are not inferred.",
        "A shallow repository may omit reachable history outside the reported ranges.",
    ]
    summary = {
        "risk_groups": len(risks),
        "high": sum(item["risk"] == "high" for item in risks),
        "possible": sum(item["risk"] == "possible" for item in risks),
        "file_overlap": sum(item["risk"] == "file-overlap" for item in risks),
        "file_overlaps": len(file_overlaps),
        "interactions": interaction_count,
        "uncertainty": {
            "heuristic": True,
            "shallow_history": shallow,
            "binary_files_analyzed": False,
            "semantic_interactions_analyzed": False,
        },
    }
    return {
        "schema_version": 1,
        "repository": str(root),
        "branch": branch,
        "upstream": upstream,
        "merge_base": base,
        "shallow": shallow,
        "complete": not shallow,
        "limitations": limitations,
        "summary": summary,
        "branch_commits": ranges["branch"],
        "upstream_commits": ranges["upstream"],
        "file_overlaps": file_overlaps,
        "risks": risks,
    }


def dumps(report: dict[str, Any]) -> str:
    """Serialize with deterministic key ordering and indentation."""
    return json.dumps(report, ensure_ascii=True, sort_keys=True, indent=2) + "\n"
