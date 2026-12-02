# Git Change Impact Analyzer

A deterministic, local-only analyzer that ranks likely related paths from bounded Git history. It uses rename-aware `git log` path records, co-change frequency, line churn, and line ownership concentration. It does not access the network.

```sh
cargo run --manifest-path projects/git-change-impact-analyzer/Cargo.toml -- . --files src/lib.rs,src/main.rs --limit 200 --format json
```

`--files` accepts comma-separated repository-relative paths. `--include-merges` opts into merge commits, measured against their first parent. Merge commits are excluded by default; the library ingestion API allows them. Output JSON has a stable field and path order. Scores are a transparent weighted sum: direct change 0.45, normalized co-change 0.35, normalized line churn 0.15, and ownership concentration 0.05.
