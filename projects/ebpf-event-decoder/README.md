# Bounded eBPF Event Decoder

This crate incrementally decodes Linux perf records and BPF ring-buffer records into typed JSON events. It bounds retained input and individual record sizes, reports offsets for malformed or incomplete data, preserves unknown payloads, and can decode circular ring snapshots without a kernel.

## Commands

```sh
cargo test --manifest-path projects/ebpf-event-decoder/Cargo.toml --all-targets
cargo run --manifest-path projects/ebpf-event-decoder/Cargo.toml -- decode projects/ebpf-event-decoder/fixtures/wrapped-lossy-ring.bin --json
cargo run --manifest-path projects/ebpf-event-decoder/Cargo.toml -- summarize projects/ebpf-event-decoder/fixtures/wrapped-lossy-ring.bin
cargo run --manifest-path projects/ebpf-event-decoder/Cargo.toml -- inspect malformed.bin --format ring
cargo run --manifest-path projects/ebpf-event-decoder/Cargo.toml -- generate /tmp/ring.bin 512
```

Commands emit JSON Lines. `decode` emits one event or diagnostic per line, `summarize` emits counts, and `inspect` emits diagnostics from malformed input. Raw input defaults to the ring format. Select `--format perf` for perf-event streams. Endianness, record alignment, and record/buffer bounds can be set with `--endian`, `--alignment`, `--max-record`, and `--max-buffer`.

The generator writes an `EBR1` fixture container with a circular storage area, a start position that makes records cross the physical end, a discarded record, a sequence gap, typed events, and a busy record. The container header contains the magic, capacity, start offset, and logical byte length as little-endian `u32` fields, followed by exactly `capacity` storage bytes.

## Event payloads

Known event payloads use the 16-byte `EBPF` envelope: magic, version `1`, kind (`1` process, `2` syscall, `3` network, `4` custom), flags, and a `u64` sequence number in configured endianness. The body fields are encoded in that endianness. Process records contain `pid`, `ppid`, a `u16` executable-name length, and UTF-8 bytes. Syscall records contain `pid`, signed syscall number, and signed result. Network records contain `pid`, protocol, direction, local and remote ports, then one-byte-length-prefixed UTF-8 local and remote addresses. Custom records contain a `u32` type identifier followed by opaque bytes. Other payloads and unknown kind codes are preserved.

Perf headers follow `perf_event_header`, with type, misc, and size fields. `PERF_RECORD_LOST` records produce loss diagnostics. BPF ring records use a 32-bit length/flags word and a second 32-bit header word. The high two length bits indicate busy and discard states. Completed records advance to the configured alignment boundary.
