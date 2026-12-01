# Streaming Embedding Distribution Drift Monitor

Offline JSONL monitor for comparing embedding batches with a versioned reference. It stores only per-dimension Welford moments, a fixed norm histogram, and deterministic random-projection moments and histograms. Memory use depends on embedding dimension and sketch configuration, not the number of input rows. It does not retain raw embedding records.

JSONL records may be bare numeric arrays or objects with an `embedding` array. Every nonblank record is checked for a numeric array, finite values, consistent dimension, a maximum line size (default 1 MB), and a maximum row count (default 10 million).

```sh
python -m venv "$TMPDIR/venv"
"$TMPDIR/venv/bin/pip" install -e .
python -m embedding_drift generate /tmp/reference.jsonl --rows 10000 --dimension 16 --seed 23
python -m embedding_drift generate /tmp/stable.jsonl --rows 10000 --dimension 16 --seed 24
python -m embedding_drift generate /tmp/shifted.jsonl --rows 10000 --dimension 16 --seed 25 --shift 1.5
python -m embedding_drift reference /tmp/reference.jsonl /tmp/reference.summary.json --dimension 16 --seed 99
python -m embedding_drift compare /tmp/reference.summary.json /tmp/stable.jsonl
python -m embedding_drift compare /tmp/reference.summary.json /tmp/shifted.jsonl
python -m embedding_drift benchmark --sizes 1000,10000 --dimension 16
```

Reference summaries and reports include schema and estimator metadata. Reports contain per-dimension mean/variance deltas, norm CDF distance, projection CDF distances, configured thresholds, and actionable alerts. CDF distances use fixed-width bins, so their resolution depends on bin width and configured support. Underflow and overflow counts disclose values outside that support. These are descriptive estimates without inferential confidence intervals. Projection checks use seeded Rademacher directions, so they can miss shifts that are poorly represented by the configured projections. `--window-id` attaches an optional caller-defined batch/window label to the report. `compare` returns 0 for `ok`, 1 for an alert, and 2 for invalid input or configuration. Tune `--mean-threshold`, `--variance-ratio-threshold`, `--norm-cdf-threshold`, and `--projection-cdf-threshold` to match the pipeline's expected variation.

The synthetic generator is seeded and shifts the first coordinate by the supplied mean. The benchmark generates values on the fly and reports throughput plus an estimate of retained summary storage, demonstrating that summary storage remains bounded as row count grows.
