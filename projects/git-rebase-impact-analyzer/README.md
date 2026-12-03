# Git Rebase Impact Analyzer

An offline, read-only CLI that compares the commits unique to a branch and an
upstream after their merge base. It identifies changed paths with Git rename
detection, parses zero-context diff hunks, and reports overlapping or nearby
line edits with the commits and paths that provide the evidence.
The JSON report records path overlaps separately from line interactions and
groups risk evidence by path with every commit that changed it. It includes
risk counts and explicit uncertainty flags.
History, file counts, diff output, and adjacency checks are bounded by the
configured limits.

Run from this directory with Python 3.10 or newer.

```sh
python -m git_rebase_impact.cli feature upstream --repo /path/to/repository
```

Output is deterministic JSON. The tool exits with status 0 when it can emit a
report and status 2 when repository access or configured bounds fail. When no
merge base exists, it emits an incomplete report with no inferred interactions.
Limits can be adjusted with `--max-commits`, `--max-files`, `--max-diff-bytes`,
and `--adjacency`.

The risk levels are heuristics. Line-number comparisons can miss semantic
interactions, and cleanly mergeable edits can still be reported as possible
risks. Binary content and submodule internals are not analyzed.

Run tests with `python -m pytest` and lint with `ruff check .`.
