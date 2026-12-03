# Memory-mapped Minimal FST Dictionary Map

`minimal-fst-map` builds an immutable map from byte-string keys to unsigned 64-bit values. It uses an incrementally minimized acyclic transducer and reads the finished dictionary through a memory map, so opening an artifact does not construct a heap map of its keys.

The builder accepts nondecreasing byte order and applies an explicit duplicate policy: `Reject` reports equal adjacent keys, `KeepFirst` ignores later values for an equal key, and `Replace` keeps the last value. Descending keys always fail. The CLI uses `DuplicatePolicy::Reject`, so its input is strictly sorted. While sorted input advances, the builder closes the no-longer-shared suffix, factors the minimum output shared by each state’s final value and outgoing arcs, and interns equivalent normalized suffix states. Output arithmetic is checked. The root stores any output factored from the whole dictionary.

The version 1 artifact has an 80-byte little-endian header followed by a fixed-width state table and fixed-width arc table. The header records state, arc, and key counts; root state and output; section offsets; total length; and a CRC-32 checksum. State records identify their contiguous arc ranges and optional final output. Arcs store a byte label, target state, and output. The reader checks the checksum, exact section bounds and lengths, sorted labels, topological target IDs, output arithmetic, and reachable key count before allowing traversal. Unrecognized versions and malformed artifacts are rejected.

## Commands

Build input is UTF-8 text with one record per line: lowercase or uppercase key hex, a tab, and a nonnegative decimal value. An empty key is represented by an empty field. Blank lines and lines beginning with `#` are ignored.

```text
cargo run --release -- build --input dictionary.tsv --output dictionary.mfst
cargo run --release -- query --artifact dictionary.mfst --key-hex 616263
cargo run --release -- query --artifact dictionary.mfst --prefix-hex 6162 --limit 50
cargo run --release -- query --artifact dictionary.mfst --prefix-hex 6162 --after-hex 616263 --limit 50
cargo run --release -- verify --seed 49 --keys 100000 --corruptions 100 --json
```

Exact queries print `key-hex<TAB>value` or `NOT_FOUND`. Prefix queries return lexicographically ordered rows. `--after-hex` is an exclusive continuation key, so the last key from one page can be passed to the next request without repeating a result. The verifier generates a deterministic dictionary, compares every generated-key lookup and paginated prefix results with a `BTreeMap`, builds twice and compares artifact bytes, then checks that bad checksums and out-of-bounds offsets are rejected.

The JSON verifier output includes the seed, key and lookup counts, exact-reference agreement, byte determinism, corruption rejection counts, and artifact state, arc, and byte totals.
