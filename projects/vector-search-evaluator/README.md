# Vector Search Evaluator

An offline Python evaluator for bounded vector collections. It computes deterministic exact top-k neighbors and compares candidate result files using recall@k, precision@k, normalized discounted cumulative gain (rank quality), and latency summaries. It does not implement or connect to a vector database.

## Run

Requires Python 3.10 or newer. The package has no runtime dependencies. From this directory:

```sh
PYTHONPATH=. python3 -m pytest -q
ruff check .
PYTHONPATH=. python3 -m vector_search_evaluator --vectors vectors.jsonl --queries queries.jsonl --results ann-a.jsonl ann-b.jsonl -k 10 --metric cosine
```

The vector and query files use one JSON object per line with an `id` and numeric `values` array. Result files use `query_id`, ranked `ids`, and optional non-negative `latency_ms`. For example:

```json
{"id":"doc-1","values":[0.1,0.2]}
{"id":"q-1","values":[0.0,0.3]}
{"query_id":"q-1","ids":["doc-1"],"latency_ms":1.25}
```

Use separate files for vectors, queries, and results. Supported metrics are `euclidean`, `squared_euclidean`, `cosine`, and `dot`. Distance metrics are minimized. Dot product ranks the largest dot products first. Exact distance ties are broken by vector ID in lexicographic order.

The report includes per-query scores, missing query IDs, result records for unknown query IDs, candidate IDs absent from the vector collection, and latency count, mean, p50, p95, and max. Aggregate recall and rank quality average over all input queries, including queries with no candidate record. Precision@k divides by the requested k, so short candidate lists receive a corresponding penalty. Rank quality is NDCG@k with binary relevance against the exact top-k set.
