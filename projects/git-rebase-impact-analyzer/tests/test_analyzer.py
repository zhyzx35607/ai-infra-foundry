from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from git_rebase_impact.analyzer import Limits, _spans_interact, analyze, dumps


def git(repo: Path, *args: str) -> str:
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def commit(repo: Path, subject: str) -> None:
    git(repo, "add", "-A")
    git(repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-m", subject)


@pytest.fixture
def repo(tmp_path: Path) -> Path:
    subprocess.run(["git", "init", "-q", str(tmp_path)], check=True)
    git(tmp_path, "checkout", "-q", "-b", "upstream")
    (tmp_path / "file.txt").write_text("one\ntwo\nthree\nfour\nfive\n")
    commit(tmp_path, "base")
    git(tmp_path, "checkout", "-q", "-b", "branch")
    return tmp_path


def branches(repo: Path, branch_lines: list[str], upstream_lines: list[str]) -> None:
    (repo / "file.txt").write_text("\n".join(branch_lines) + "\n")
    commit(repo, "branch edit")
    git(repo, "checkout", "-q", "upstream")
    (repo / "file.txt").write_text("\n".join(upstream_lines) + "\n")
    commit(repo, "upstream edit")
    git(repo, "checkout", "-q", "branch")


def test_disjoint_and_same_line_edits(repo: Path, tmp_path: Path) -> None:
    branches(repo, ["ONE", "two", "three", "four", "five"],
             ["one", "two", "three", "four", "FIVE"])
    report = analyze(repo, "branch", "upstream")
    assert report["branch_commits"][0]["paths"][0]["path"] == "file.txt"
    assert report["upstream_commits"][0]["paths"][0]["path"] == "file.txt"
    assert report["risks"] == []
    assert report["file_overlaps"][0]["assessment"] == "disjoint"
    same_line_repo = tmp_path / "same-line"
    make_repo(same_line_repo)
    branches(same_line_repo, ["one", "two", "THREE", "four", "five"],
             ["one", "two", "THREE", "four", "five"])
    report = analyze(same_line_repo, "branch", "upstream")
    assert report["risks"][0]["risk"] == "high"
    assert report["risks"][0]["matches"][0]["hunk_interactions"][0]["relation"] == "overlap"


def test_insertions_at_same_boundary_overlap(repo: Path) -> None:
    branches(repo, ["one", "inserted by branch", "two", "three", "four", "five"],
             ["one", "inserted upstream", "two", "three", "four", "five"])
    report = analyze(repo, "branch", "upstream")
    assert report["risks"][0]["risk"] == "high"
    assert report["risks"][0]["matches"][0]["hunk_interactions"][0]["relation"] == "overlap"


def test_touching_changed_line_spans_are_adjacent(repo: Path) -> None:
    branches(repo, ["one", "TWO", "three", "four", "five"],
             ["one", "two", "THREE", "four", "five"])

    report = analyze(repo, "branch", "upstream")
    interaction = report["risks"][0]["matches"][0]["hunk_interactions"][0]

    assert interaction["relation"] == "adjacent"
    assert interaction["line_distance"] == 1


def test_shared_output_name_with_different_base_identity_is_file_overlap(repo: Path) -> None:
    (repo / "file.txt").rename(repo / "shared.txt")
    commit(repo, "rename file")
    git(repo, "checkout", "-q", "upstream")
    (repo / "shared.txt").write_text("unrelated content\n")
    commit(repo, "add shared name")
    git(repo, "checkout", "-q", "branch")

    report = analyze(repo, "branch", "upstream")
    risk = report["risks"][0]
    match = risk["matches"][0]

    assert risk["risk"] == "file-overlap"
    assert match["file_overlap"] is True
    assert match["hunk_interactions"] == []
    assert any("file-level collision" in reason for reason in match["reasons"])


def test_risk_evidence_lists_every_commit_that_changed_the_path(repo: Path) -> None:
    (repo / "file.txt").write_text("one\nTWO\nthree\nfour\nfive\n")
    commit(repo, "branch first edit")
    (repo / "file.txt").write_text("one\nTWO\nthree\nFOUR\nfive\n")
    commit(repo, "branch second edit")
    git(repo, "checkout", "-q", "upstream")
    (repo / "file.txt").write_text("one\nUPSTREAM\nthree\nfour\nfive\n")
    commit(repo, "upstream edit")
    git(repo, "checkout", "-q", "branch")

    report = analyze(repo, "branch", "upstream")
    risk = report["risks"][0]

    assert [item["subject"] for item in risk["branch_commits"]] == [
        "branch first edit",
        "branch second edit",
    ]
    assert [item["hash"] for item in risk["branch_commits"]] == [
        item["hash"] for item in report["branch_commits"]
    ]


def test_shallow_history_is_incomplete_and_read_only(repo: Path, tmp_path: Path) -> None:
    (repo / "file.txt").write_text("ONE\ntwo\nthree\nfour\nfive\n")
    commit(repo, "branch edit")
    git(repo, "checkout", "-q", "upstream")
    (repo / "file.txt").write_text("one\ntwo\nthree\nfour\nFIVE\n")
    commit(repo, "upstream edit")

    shallow = tmp_path / "shallow"
    subprocess.run(
        ["git", "clone", "--quiet", "--depth=1", "--branch", "branch",
         repo.as_uri(), str(shallow)],
        check=True,
    )
    subprocess.run(
        ["git", "-C", str(shallow), "fetch", "--quiet", "--depth=1", "origin",
         "upstream:refs/remotes/origin/upstream"],
        check=True,
    )
    index_before = (shallow / ".git" / "index").read_bytes()
    shallow_boundary_before = (shallow / ".git" / "shallow").read_bytes()
    status_before = git(shallow, "status", "--porcelain=v1", "-z")

    report = analyze(shallow, "branch", "origin/upstream")

    assert report["shallow"] is True
    assert report["complete"] is False
    assert report["summary"]["uncertainty"]["shallow_history"] is True
    assert (shallow / ".git" / "index").read_bytes() == index_before
    assert (shallow / ".git" / "shallow").read_bytes() == shallow_boundary_before
    assert git(shallow, "status", "--porcelain=v1", "-z") == status_before


def test_insertion_inside_changed_span_and_grouped_summary(repo: Path) -> None:
    assert _spans_interact(2, 2, 1, 4)
    branches(repo, ["one", "TWO", "three", "four", "five"],
             ["one", "two", "three", "FOUR", "five"])
    report = analyze(repo, "branch", "upstream")
    assert report["risks"][0]["risk"] == "possible"
    assert report["summary"] == {
        "risk_groups": 1, "high": 0, "possible": 1, "interactions": 1,
        "file_overlap": 0, "file_overlaps": 1,
        "uncertainty": {"heuristic": True, "shallow_history": False,
                        "binary_files_analyzed": False,
                        "semantic_interactions_analyzed": False},
    }


def test_commit_limit_is_enforced(repo: Path) -> None:
    (repo / "file.txt").write_text("ONE\ntwo\nthree\nfour\nfive\n")
    commit(repo, "first branch edit")
    (repo / "file.txt").write_text("ONE\ntwo\nthree\nfour\nFIVE\n")
    commit(repo, "second branch edit")
    with pytest.raises(RuntimeError, match="commit limit exceeded"):
        analyze(repo, "branch", "upstream", Limits(commits=1))


def test_aggregate_diff_output_limit_is_enforced(repo: Path) -> None:
    branches(repo, ["ONE", "two", "three", "four", "five"],
             ["one", "two", "three", "four", "FIVE"])

    with pytest.raises(RuntimeError, match="output limit exceeded"):
        analyze(repo, "branch", "upstream", Limits(diff_bytes=1))


def test_rename_identity(repo: Path) -> None:
    (repo / "file.txt").rename(repo / "renamed.txt")
    (repo / "renamed.txt").write_text("one\ntwo\nTHREE\nfour\nfive\n")
    commit(repo, "rename and edit")
    git(repo, "checkout", "-q", "upstream")
    (repo / "file.txt").write_text("one\ntwo\nthree\nfour\nFIVE\n")
    commit(repo, "upstream edit")
    git(repo, "checkout", "-q", "branch")
    report = analyze(repo, "branch", "upstream")
    assert report["risks"]
    assert any("Rename-aware path identity matched" in match["reasons"]
               for risk in report["risks"] for match in risk["matches"])


def test_missing_merge_base(repo: Path) -> None:
    git(repo, "checkout", "--orphan", "unrelated")
    (repo / "other.txt").write_text("unrelated\n")
    commit(repo, "unrelated root")
    report = analyze(repo, "unrelated", "upstream")
    assert report["merge_base"] is None
    assert report["complete"] is False
    assert report["summary"]["risk_groups"] == 0


def test_cli_is_deterministic_and_read_only(repo: Path, tmp_path: Path) -> None:
    same_line_repo = tmp_path / "cli-repo"
    make_repo(same_line_repo)
    branches(same_line_repo, ["one", "two", "THREE", "four", "five"],
             ["one", "two", "THREE", "four", "five"])
    index_before = (same_line_repo / ".git" / "index").read_bytes()
    status_before = git(same_line_repo, "status", "--porcelain=v1", "-z")
    env = dict(os.environ, PYTHONPATH=str(Path(__file__).parents[1]))
    command = [sys.executable, "-m", "git_rebase_impact.cli", "branch", "upstream", "--repo", str(same_line_repo)]
    first = subprocess.check_output(command, env=env)
    second = subprocess.check_output(command, env=env)
    assert first == second == (dumps(analyze(same_line_repo, "branch", "upstream")).encode())
    parsed = json.loads(first)
    assert parsed["risks"][0]["risk"] == "high"
    assert (same_line_repo / ".git" / "index").read_bytes() == index_before
    assert git(same_line_repo, "status", "--porcelain=v1", "-z") == status_before


def make_repo(path: Path) -> None:
    subprocess.run(["git", "init", "-q", str(path)], check=True)
    git(path, "checkout", "-q", "-b", "upstream")
    (path / "file.txt").write_text("one\ntwo\nthree\nfour\nfive\n")
    commit(path, "base")
    git(path, "checkout", "-q", "-b", "branch")
