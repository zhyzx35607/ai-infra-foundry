# tokenizer-bpe-rs

This crate trains and runs a deterministic byte-level BPE tokenizer. IDs 0 through 255 represent individual bytes, so any input byte sequence can be encoded and decoded. CLI text arguments are UTF-8, while the library accepts arbitrary bytes.

Training counts adjacent token pairs over the corpus and adds the most frequent pair at each rank. Equal-frequency pairs are resolved by the lexicographically smallest `(left_id, right_id)`, and replacements proceed left to right without overlap. Repeated pre-tokens share training state while retaining their corpus frequency weight. The vocabulary limit includes the 256 base byte tokens.

Compatibility uses artifact version 1 and the `utf8-whitespace-v1` pre-tokenizer. It splits on ASCII whitespace bytes, giving each whitespace byte its own pre-token and keeping other byte spans separate. The name is fixed for compatibility. It does not depend on Unicode word-boundary libraries. The JSON artifact is wrapped in a versioned envelope with a SHA-256 checksum over the deterministic artifact payload. Loading rejects unsupported versions, invalid merges, unknown fields, and checksum mismatches.

`Artifact::encode` supports one-off calls. For corpus encoding, create an `Encoder` once with `Encoder::new` and reuse it to avoid rebuilding the merge-rank table for every input. Decoding validates token IDs and returns the original bytes.

Corpus training reads newline-delimited records with defaults of one million records, 64 MiB total content, and 1 MiB per record. The reader bounds memory for an oversized record and drains its remainder before continuing. Limits can be set with positional values or options.

```text
cargo run --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- train corpus.txt tokenizer.json 320
cargo run --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- train corpus.txt tokenizer.json 320 --min-frequency 2 --max-lines 1000000 --max-bytes 67108864
cargo run --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- encode tokenizer.json 'hello world'
cargo run --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- decode tokenizer.json 104,101,108
cargo run --release --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- benchmark --seed 71
```

The benchmark uses a seeded corpus, checks every encoded row against a simple sequential-merge reference, and reports training, optimized encoding, and reference encoding throughput.
