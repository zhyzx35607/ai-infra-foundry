# Rolling delta transfer

`rolling-delta-transfer` is a standalone Go module for constructing and applying
binary deltas. It signs fixed-size source blocks with a rolling Adler-style weak
checksum and SHA-256 confirmation, then scans the target with a rolling window to
find reusable source ranges. Unmatched bytes become bounded literal records.

The versioned patch records the source length and SHA-256 identity, checked copy
ranges, and the reconstructed target length and SHA-256 digest. Applying a patch
validates the base and target before atomically replacing the destination. The
decoder also enforces a caller-provided output limit. A partial final source
block is signed and may be reused.

Build the CLI from this directory with:

```sh
go build ./cmd/deltax
```

Create signatures, encode a target, and apply the patch:

```sh
deltax signature --block-size 65536 old.bin old.sig
deltax delta --max-signature-memory 268435456 old.sig new.bin update.patch
deltax apply --max-output-bytes 1073741824 old.bin update.patch restored.bin
```

`--max-signature-memory` bounds the retained signature and matching index;
`--max-instruction-bytes` limits literal record size. The delta command reports
copied and literal byte counts on standard error.

Run the deterministic insertion, deletion, shifted-block, and high-entropy
workloads, including wrong-base and corrupted-patch rejection checks, with:

```sh
go run ./cmd/deltacheck --seed 731 --cases 100 --require-byte-equality
```
