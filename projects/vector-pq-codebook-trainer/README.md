# Vector PQ Codebook Trainer

Offline deterministic product quantization for JSONL embedding vectors. A record is either a numeric JSON array or an object with a `vector` array. Input parsing enforces line and row limits, finite numeric coordinates, consistent dimensions, and divisibility by the requested subspace count.

```sh
python -m venv "$TMPDIR/venv"
"$TMPDIR/venv/bin/pip" install -e .
vector-pq train fixtures/train.jsonl /tmp/codebook.json --subspaces 2 --clusters 1 --seed 7
vector-pq evaluate /tmp/codebook.json fixtures/heldout.jsonl
```

Training uses seeded sampling without replacement for initial centroids, deterministic lowest-index tie breaks, mean updates, stable retention of empty clusters, and a hard iteration limit. Codebook JSON is canonical (sorted keys and compact separators), making identical inputs/configuration byte reproducible. Evaluation emits encoded centroid indices and mean squared reconstruction error averaged over coordinates, plus per-subspace MSE. The CLI exits 2 on invalid input or configuration.
