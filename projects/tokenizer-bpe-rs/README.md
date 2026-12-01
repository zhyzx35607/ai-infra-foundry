# tokenizer-bpe-rs

A deterministic byte-level BPE trainer and encoder. The base vocabulary maps each byte to its numeric value from 0 through 255. Training treats ASCII-whitespace-delimited byte spans as separate pre-tokens and adds the most frequent adjacent pair at each rank. Equal-frequency pairs are resolved by lexicographically smallest `(left_id, right_id)`. Each selected pair is replaced left-to-right without overlap. Minimum pair frequency is two in the CLI.

The JSON artifact uses format `byte-level-bpe`, version 1, base vocabulary size 256, and the compatibility policy `utf8-whitespace-v1`. Merge IDs begin at 256 and refer only to earlier IDs. The encoder accepts arbitrary bytes, while CLI input is UTF-8 text. Decoding expands token IDs to their exact byte sequence.

Corpus training reads newline-delimited records with default limits of one million records, 64 MiB total, and 1 MiB per record. Limits are configurable on the train command. Truncation occurs at byte boundaries and does not require valid UTF-8.

```text
cargo run --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- train corpus.txt tokenizer.json 320
cargo run --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- encode tokenizer.json 'hello world'
cargo run --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- decode tokenizer.json 104,101,108
cargo run --manifest-path projects/tokenizer-bpe-rs/Cargo.toml -- benchmark 42 10000 128 320
```
