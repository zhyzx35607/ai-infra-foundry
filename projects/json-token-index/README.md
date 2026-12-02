# json-token-index

`json-token-index` validates JSON and builds a compact pre-order index of byte spans. It does not deserialize the input document into a value tree. Each indexed token records its kind, source range, depth, parent token, and exclusive subtree boundary; object value tokens also point to their key token. Queries therefore skip nested subtrees and return exact slices in the caller-owned source.

The library exposes `JsonIndexer::feed` for arbitrarily chunked input, including chunks that split UTF-8 scalars and escape sequences. It enforces the input cap while accepting chunks and creates the index when `finish` is called. `TokenIndex::parse` is the convenient slice-based entry point. Limits cover total input bytes, metadata token count (including object key strings), container nesting (root container depth is zero), and decoded UTF-8 string bytes for keys and values. Errors include a category and absolute byte offset. Duplicate object keys resolve to the first member.

Run the tests and lints from this directory:

```sh
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

The JSONL CLI accepts one record per line:

```json
{"json":"{\"users\":[{\"name\":\"Ada\"}]}","queries":[{"path":["users",0,"name"]}]}
```

Each query path uses strings for object keys and nonnegative integers for array indices. The output includes query values and source spans. Limits are set with `--max-bytes`, `--max-tokens`, `--max-depth`, and `--max-string-bytes`.

`python3 bench/run.py --rows 100000` generates a deterministic large record, executes the release CLI, checks query values against the generated reference document, and reports byte throughput and allocated token metadata capacity. Build output is kept under Cargo's configured target directory; the script does not commit fixture or build artifacts.
