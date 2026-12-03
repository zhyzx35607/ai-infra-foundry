# Streaming CTC Prefix Beam Decoder

A self-contained Rust decoder for raw speech or OCR frame logits. It keeps separate blank-ending and nonblank-ending scores for each label prefix, so repeated labels follow CTC semantics across frame and chunk boundaries. The decoder applies deterministic beam pruning after each frame, can retain only the strongest nonblank tokens per frame, and bounds emitted prefix length.

## Commands

Run the deterministic correctness check, including exhaustive path enumeration and chunk-partition comparisons:

```sh
cargo run --release -- verify --seed 46 --exhaustive --chunk-partitions --json
```

Decode generated logits:

```sh
cargo run --release -- decode --synthetic --seed 46 --frames 12 --vocab 8 --blank 0 --beam-width 16 --nbest 5 --json
```

Decode local logits from a text file. Each nonempty line is one frame; values can be separated by spaces or commas. Rows must all contain the same number of class logits. `-inf` marks an impossible class; NaN and positive infinity are rejected.

```sh
cargo run --release -- decode --input logits.txt --blank 0 --beam-width 32 --token-prune 12 --max-prefix-len 256 --nbest 10 --json
```

`--blank` is a class index. Token pruning keeps the strongest requested number of nonblank classes on every frame while always retaining blank. JSON output includes n-best token sequences and log scores, plus the number of active prefixes after each frame. The verify command reports exhaustive agreement when pruning is disabled and checks that frame-level pruning gives the same result under different input chunk partitions.

## Streaming API

Create a `StreamingDecoder` with a fixed vocabulary and decoding policy, feed frames through `push_frame` or chunks through `push_chunk`, and inspect `hypotheses(n)`. `reset` returns the decoder to its initial stream state while keeping its configuration and lexicon. `snapshot` and `restore` preserve the beam, constraint state, and processed-frame count for resumable streams. Invalid frame shapes and NaN or positive-infinite logits return errors without advancing the stream; an all-negative-infinity frame is accepted as an impossible frame and empties the beam.

An optional `LexiconTrie` rejects token extensions without a matching edge and adds the edge's configured score to that extension. Trie state is part of each prefix and is included in snapshots.
