# Bounded Canonical JSON Engine

This crate parses one JSON value under configurable input-byte, nesting, collection-size, and value-count limits. It rejects duplicate object keys, emits compact deterministic JSON, and computes a SHA-256 digest over the emitted bytes.

## Canonical profile

- Object keys are decoded strings sorted in ascending UTF-8 byte order. Arrays retain their input order.
- Strings preserve decoded Unicode without normalization. Non-ASCII characters are emitted as UTF-8, quotes and backslashes are escaped, the standard short escapes are used for backspace, tab, line feed, form feed, and carriage return, and other U+0000–U+001F controls use lowercase `\\u00xx` escapes. Slash is unescaped. Output contains no insignificant whitespace.
- Numbers are normalized as exact base-10 values, without conversion through a binary floating-point type. Exponents are expanded into decimal notation, insignificant fractional zeroes are removed, and every spelling of negative or positive zero becomes `0`.
- Exponent magnitudes greater than 308 are valid JSON syntax but unsupported by this profile. This bound keeps exponent expansion predictable. The input-byte limit also bounds the length of a number's significand.
- JSON whitespace is limited to space, tab, carriage return, and line feed. Invalid syntax, trailing data, duplicate decoded keys, non-JSON whitespace, and unsupported number exponents are diagnosed with a byte offset.

`max_depth` counts the root value at depth zero, with each contained array element or object value increasing depth by one. The parser has a safety ceiling of 256. `max_collection_len` limits each array's element count and each object's property count. `max_items` counts values, including the root and object property values, but excludes object keys. The default limits are 1 MiB of input, depth 64, 100,000 entries per collection, and 200,000 values.

The public `canonicalize` function returns canonical bytes and their lowercase SHA-256 digest. Errors are categorized as invalid input, a resource limit, or an unsupported profile feature. The CLI reads standard input and emits one JSON object containing only `canonical` and `sha256`; failures go to stderr with a nonzero exit status.

```sh
printf '%s' '{"z":1.0,"a":1e2}' | cargo run --quiet --manifest-path projects/canonical-json-engine/Cargo.toml
cargo test --manifest-path projects/canonical-json-engine/Cargo.toml
cargo fmt --manifest-path projects/canonical-json-engine/Cargo.toml --check
cargo clippy --manifest-path projects/canonical-json-engine/Cargo.toml --all-targets -- -D warnings
```

CLI resource limits can be adjusted with `--max-bytes`, `--max-depth`, `--max-collection`, and `--max-items`.
