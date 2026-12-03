# TCP Ring All-Reduce

This module runs a CPU sum all-reduce across separate local rank processes. The launcher starts one process per rank, establishes a directed TCP ring, and coordinates a ring reduce-scatter followed by ring all-gather. A run succeeds only after each rank has reconstructed the full element-wise sum and matched the sequential reference.

Protocol version 1 uses a 50-byte big-endian header followed by little-endian float64 values. The header carries a 16-byte run identifier, source and destination ranks, phase, step, chunk index, payload length, and CRC32-IEEE payload checksum. Receivers reject unsupported versions, invalid phases, malformed or oversized lengths, and checksum mismatches, then validate the peer and exact expected phase/step/chunk before reducing or storing data.

Vectors are split into balanced contiguous partitions, where the first `length % ranks` partitions have one extra element. Large partitions are sent as fixed-size fragments. When the vector is shorter than the rank count, empty partitions still participate in every protocol step as zero-element frames, so rank sequencing remains uniform. Each rank retains its input/output vector and uses at most one outgoing and one incoming fragment plus fixed codec scratch for transport; the reported `max_buffer_bytes` and `buffer_limit_bytes` describe those bounded communication buffers, excluding the vector itself and kernel socket buffers.

The launcher starts each rank once and does not retry a failed collective or report partial success. TCP connection attempts may repeat only during bounded startup while successor listeners are coming up; the context deadline covers that phase. A deadline or any rank/protocol failure tears down the connections and exits nonzero. Results are emitted as one JSON object on success, including per-rank parity, elapsed time, transferred wire bytes, and the transport buffer bound. Diagnostic text goes to stderr.

Run a local collective with:

```sh
go run ./cmd/launcher --ranks 3 --length 17 --seed 188
```

Inject a rank crash or a corrupt frame to exercise failure termination and checksum validation:

```sh
go run ./cmd/launcher --ranks 3 --length 17 --seed 188 --inject-rank-failure
go run ./cmd/launcher --ranks 2 --length 17 --seed 188 --inject-corrupt-frame
```

The behavioral verifier runs real rank processes across the required rank/vector matrix, checks every reported rank against the reference, validates the reported buffer bound and byte/time counters, and confirms both injected faults exit nonzero within bounded time:

```sh
python3 scripts/verify.py --ranks 2,3,5 --lengths 1,17,100003 --seed 188 --inject-rank-failure
```

`go test -race ./...` and `go vet ./...` provide the module-level checks. No external Go dependencies are required.
