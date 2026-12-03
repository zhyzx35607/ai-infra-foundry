# LLM Prefix Memory Estimator

This crate estimates prompt memory and reuse from token-level overlap. It builds a deterministic prefix trie, radix-compresses unary paths, and reports both the logical token-prefix count and the compressed structure size. It does not simulate cache eviction or request scheduling.

Each non-empty JSONL line is one request:

```json
{"tokens":[1,2,3],"weight":4,"segment":"interactive","token_bytes":[2,2,2]}
```

`tokens` is an array of unsigned token IDs (`token_ids` is accepted as an alias). `weight` is a positive request multiplicity and defaults to 1. `segment` defaults to the empty string. Optional `token_bytes` gives the per-layer byte cost for each token position (`token_costs` is accepted as an alias); when omitted, every token uses `--bytes-per-token`. If rows disagree on a shared prefix token's byte cost, the shared estimate stores the maximum cost observed for that prefix. The parser bounds line bytes, request count, tokens per request, and total tokens.

The unshared estimate counts every prompt token for every weighted request. The shared estimate stores each distinct token-prefix node once. Both estimates multiply per-layer token bytes by the configured number of layers. The report includes weighted and unweighted prefix reuse, deterministic top shared prefixes, exact radix-compressed node / edge / edge-label counts, memory savings, and segments whose savings fraction is at or below the configured low-reuse threshold.

Run on a file or stream JSONL through stdin:

```sh
cargo run --offline --manifest-path projects/llm-prefix-memory-estimator/Cargo.toml -- \
  projects/llm-prefix-memory-estimator/fixtures/synthetic.jsonl \
  --bytes-per-token 1 --layers 2 --low-reuse-threshold 0
```

Without a workload path, the CLI reads stdin. The default report is stable JSON, and rerunning the same input and options produces byte-identical output. Use `--help` for parser limits and report-size options.

The included synthetic fixture has six distinct non-empty prefixes, five radix-compressed nodes including the root, four compressed edges, and six token IDs across edge labels. With its explicit byte costs and two layers it reports 28 unshared bytes, 20 shared bytes, and 8 saved bytes.
