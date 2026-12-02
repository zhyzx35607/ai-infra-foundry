# Unigram Tokenizer

A self-contained Rust implementation of bounded JSONL corpus ingestion, deterministic unigram vocabulary construction, likelihood-scored pruning, and Viterbi lattice encoding. Models are stored as JSON and do not rely on pretrained artifacts.

Corpus records are JSON objects with a string `text` field. The reader normalizes each string with Unicode NFKC followed by Unicode lowercase and enforces total-byte, record-count, and line-size limits. Model token IDs follow lexicographic token order. Scores are log-frequency estimates, so Viterbi maximizes the sum of token scores. Encoding reports half-open UTF-8 byte offsets into the input and ranked token alternatives at each chosen segment.

```sh
cargo run --manifest-path Cargo.toml -- train --input corpus.jsonl --model model.json --min-vocab 20 --max-vocab 2000
cargo run --manifest-path Cargo.toml -- encode --model model.json --text 'Tokenizer experiments'
cargo run --manifest-path Cargo.toml -- inspect --model model.json
cargo run --manifest-path Cargo.toml -- benchmark --seed 327 --records 1000 --iterations 5
```

The benchmark generates a reproducible synthetic corpus from its seed and prints a model fingerprint, throughput, and token count.

## Verification

```sh
cargo test --manifest-path Cargo.toml
cargo clippy --manifest-path Cargo.toml --all-targets -- -D warnings
```
