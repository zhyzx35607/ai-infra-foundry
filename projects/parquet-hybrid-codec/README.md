# Parquet hybrid level and dictionary-index codec

A bounded Rust implementation of the Parquet RLE/bit-packed hybrid encoding used for definition levels, repetition levels, and dictionary indices. The crate exposes raw hybrid bytes, four-byte little-endian length-prefixed level payloads, and dictionary-index streams whose first byte is the bit width.

Hybrid headers are unsigned varints. An even header stores an RLE value count in its upper bits; an odd header stores a group count in its upper bits, with each bit-packed group containing eight values. Bit-packed values are written least-significant-bit first. RLE values use the minimum whole-byte little-endian representation for the configured width. Encoders pad the last packed group with zero values.

The project-local `fixtures/interop.json` vectors are literal byte vectors derived from the encoding rules in the Apache Parquet format specification, *Encodings: RLE/Bit-Packing Hybrid*. They include raw RLE and packed runs, mixed runs, zero- and 32-bit widths, final-group padding, and both framing conventions. They are intended as implementation-independent wire-format fixtures, rather than output captured from a particular library version.

Run the unit tests and seeded verifier from this directory:

```sh
cargo test
cargo run --release -- verify --seed 1811 --cases 10000 --interop fixtures/interop.json
```

The CLI supports hexadecimal or binary payload input, bounded decoding, and consumed-byte reporting. See `--help` for command syntax.
