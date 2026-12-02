# SafeTensors Header and Tensor-Layout Auditor

The CLI reads the eight-byte little-endian header length, buffers only the bounded JSON header, and streams the payload in fixed 64 KiB chunks. It reports JSON findings with stable codes and absolute file byte offsets. Semantic header findings point to the beginning of the JSON header at byte 8. Findings about ranges point to the corresponding payload position.

```text
cargo run --offline --release -- projects/safetensors-layout-auditor/fixtures/valid.safetensors
cargo run --offline -- - < artifact.safetensors
cargo run --offline -- --max-header-bytes 1048576 --max-tensors 50000 --max-rank 32 --max-dimension 1000000000 model.safetensors
```

Exit status is 0 for a structurally clean file, 1 when audit findings invalidate the layout, and 2 for framing, I/O, or limit errors. A gap or unclaimed trailing payload is a warning. Unsupported dtypes, inconsistent lengths, out-of-bounds ranges, overlaps, duplicate names, and arithmetic overflow are errors.

Run `python3 tools/make_fixtures.py` to regenerate binary fixtures. `python3 tools/benchmark.py` measures header parsing on generated files and reports elapsed throughput and peak process RSS. The benchmark keeps tensor payloads sparse/generated and does not materialize them in the auditor.
