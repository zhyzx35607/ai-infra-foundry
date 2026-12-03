# TCP Ring All-Reduce

This independent Go module implements a CPU FP32 sum all-reduce across rank processes connected over loopback TCP. The public `ring.AllReduce` API accepts a caller-provided tensor and returns a separate result slice with transport statistics. Each collective performs ring reduce-scatter followed by ring all-gather. The runtime supports uneven contiguous partitions and tensors shorter than the rank count. Empty partitions still exchange sequenced frames so every rank follows the same protocol rounds.

## Wire protocol

Every frame carries the membership epoch, collective ID, ring round, phase, chunk index, source and destination ranks, and bounded payload length. A readiness phase confirms the full ring is connected before data movement. Reduce-scatter, all-gather, and abort propagation use distinct phase values. Receivers validate membership and collective identity, the expected peer and phase, the round and chunk sequence, and the exact payload size before accepting a frame. Malformed frames and protocol mismatches fail the collective.

Chunks bound communication memory independently of tensor size. Each exchange has at most one outgoing and one incoming chunk, and network reads and writes use the collective deadline. When a peer disconnects or a transport/protocol error occurs, detecting ranks propagate abort frames over writable successors. Ranks return an error rather than treating partial output as a completed collective.

Abort diagnostics are truncated to the smaller of 256 bytes and the active frame payload cap, so control frames obey the same allocation bound as data frames. A disconnected rank closes both adjacent links; all remaining ranks return errors as those link failures propagate, while ranks with a writable successor relay abort frames.

## Reduction order

For shard `j`, reduce-scatter starts with rank `j`'s local FP32 values and adds each following rank's contribution in clockwise order, wrapping at the end of the ring. The per-element order is therefore `j, j+1, ..., ranks-1, 0, ..., j-1`. Each addition rounds to FP32. All-gather distributes the completed shards without further arithmetic. The scalar reference uses this same order, since floating-point addition is not associative.

## Verification

From this directory, run the required multi-process verification:

```sh
go run ./cmd/ringreduce verify --seed 1706 --ranks 4 --cases 100 --inject-peer-failure --timeout 15s
```

The verifier starts separate rank processes, compares each completed tensor against the ordered scalar reference, and reports throughput and wire bytes. With `--inject-peer-failure`, it also terminates a rank after its first reduce-scatter round and reports how long the remaining ranks take to abort.

Run the module checks with:

```sh
go test -race ./...
go vet ./...
```

The module uses only the Go standard library.
