# grammar-fuzz-engine

A standalone deterministic JSON grammar generator and structure-aware mutator. Grammars are JSON objects with a `root` production and optional named `definitions`. Productions use a `type` tag: `null`, `bool`, `integer`, `number`, `string`, `enum`, `array`, `object`, and `ref`.

```sh
cargo run --manifest-path projects/grammar-fuzz-engine/Cargo.toml -- run --grammar schema.json --seed 42 --iterations 100
```

Each JSONL case records the initial seed, iteration, derived case seed, canonical digest, novelty flags, and generated value; the final record reports corpus statistics. Set `--mode mutate --input seed.json` to mutate a JSON seed. `--max-depth`, `--max-bytes`, and `--max-nodes` bound outputs. Recursive references terminate at the depth bound. Corpus novelty combines canonical JSON digests with coarse structural fingerprints.
