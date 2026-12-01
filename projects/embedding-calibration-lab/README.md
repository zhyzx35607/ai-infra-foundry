# Embedding Calibration Lab

Offline diagnostics for labeled embedding pairs. The package reads bounded JSONL locally and does not store embeddings or implement retrieval.

Each non-empty JSONL record has `left` and `right` numeric arrays, a binary `label` (`1` for relevant), and an optional non-empty `slice` string. All vectors in an input must have the same dimension. Similarity options are cosine, dot product, and negative Euclidean distance so larger scores always indicate a stronger match.

Run the included fixture from this directory with:

```sh
PYTHONPATH=. python -m embedding_calibration_lab fixtures/synthetic.jsonl
```

The versioned JSON report includes a deterministic sorted round-robin train/validation partition, temperature fitted on training logits, maximum-F1 threshold selection, Brier score, fixed-width probability ECE, precision/recall counts, ROC-AUC, NDCG, score histogram, and validation slice metrics. Records are retained only up to `--max-rows`; individual lines are limited by `--max-line-bytes`.
