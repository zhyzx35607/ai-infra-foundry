# Batched logit sampler

This isolated Rust crate provides a CPU sampling kernel with reusable scratch buffers. It applies repetition, presence, and frequency penalties before temperature scaling, then applies top-k, top-p, and min-p filtering in that order. NaN and negative-infinity logits have no support. Positive-infinity logits share support uniformly. A zero temperature selects the lowest token ID among the maximum valid scores. Exact score ties are ordered by token ID.

Sparse history entries are `(token_id, count)` pairs. Repetition penalty is applied once to a seen token, while presence and frequency penalties use the token's aggregated history count. Bans remove tokens after penalties. Top-p retains the smallest descending-score prefix whose mass reaches `p`. Min-p retains tokens whose unnormalized weight is at least `min_p` times the largest remaining weight. A top-k value of zero or fully filtered logits produces empty support.

Run a sample with explicit logits and filters.

```sh
cargo run --manifest-path projects/batched-logit-sampler/Cargo.toml -- sample \
  --logits 2.0,1.0,0.0 --seed 20320 --sequence 7 --temperature 0.8 \
  --top-k 2 --top-p 0.9 --min-p 0.01
```

The verifier compares support exactly and each probability within an absolute tolerance of `1e-10` against a separate full-sort f64 oracle. It also checks that changing sequence order and batch grouping preserves every sequence's sampled tokens.

```sh
cargo run --release --manifest-path projects/batched-logit-sampler/Cargo.toml -- verify --seed 20320 --cases 2000
cargo run --release --manifest-path projects/batched-logit-sampler/Cargo.toml -- bench --vocab 128000 --batch 16 --steps 100 --json
```

The benchmark reuses one worker scratch buffer across the batch and reports its capacity-growth events alongside throughput. The counter-based random stream is keyed by seed, sequence ID, and decoding step, so batching order does not consume another sequence's random values.
