# QUIC loss-recovery and PTO trace analyzer

This offline analyzer reconstructs packet state by connection and QUIC packet-number space. It explains ACK processing, loss declarations, possible spurious loss, PTO timer transitions, probe escalation, and retained unacknowledged packets. It analyzes recovery state only; it does not simulate congestion control or parse packet payloads.

## JSONL event format

Each line is one event with an integer millisecond timestamp, a connection identifier, and a typed event object:

```json
{"time_ms":0,"connection_id":"c1","event":{"type":"packet_sent","space":"application_data","packet_number":1,"ack_eliciting":true,"bytes":1200}}
```

Supported packet-number spaces are `initial`, `handshake`, and `application_data`. The event types are:

- `packet_sent`: requires `space`, `packet_number`, `ack_eliciting`, and `bytes`; optional `retransmission_of` links a new packet to the packet it retransmits.
- `ack_received`: requires `space` and `ranges`. Ranges are inclusive `{ "start": N, "end": N }` objects, in ascending order, with at least one unacknowledged packet number between adjacent ranges.
- `packet_lost`: requires `space` and `packet_number`.
- `timer_update`: requires `space`, `deadline_ms` (an integer or `null`), and `pto_count`.
- `pto_probe`: requires `space`, `packet_number`, and `bytes`.

Packet numbers are scoped to their packet-number space and connection. ACK ranges are validated before they change packet state. The analyzer bounds line bytes, event count, connection count, retained packet count across all connections, ACK ranges per event, and retained diagnostic details. Inputs beyond a limit or malformed/contradictory events are diagnosed in the JSON report rather than expanded or processed without bound. Run `--help` to see defaults and option syntax.

## Replay fixtures

The fixtures exercise clean acknowledgment, packet reordering (ACKing a later packet leaves the earlier packet outstanding), a late ACK after a loss declaration and retransmission, and repeated PTO probes with growing deadlines.

```sh
cargo run --offline --manifest-path projects/quic-loss-recovery-analyzer/Cargo.toml -- fixtures/clean-ack.jsonl
cargo run --offline --manifest-path projects/quic-loss-recovery-analyzer/Cargo.toml -- fixtures/reordering.jsonl
cargo run --offline --manifest-path projects/quic-loss-recovery-analyzer/Cargo.toml -- fixtures/spurious-loss.jsonl
cargo run --offline --manifest-path projects/quic-loss-recovery-analyzer/Cargo.toml -- fixtures/pto-escalation.jsonl
```

The CLI reads stdin when no input path is supplied and writes the deterministic JSON report to stdout. Resource bounds can be set with `--max-line-bytes N`, `--max-events N`, `--max-connections N`, `--max-packets N`, `--max-ack-ranges N`, and `--max-diagnostics N`.

## Verification

```sh
cargo test --offline --manifest-path projects/quic-loss-recovery-analyzer/Cargo.toml
cargo clippy --offline --manifest-path projects/quic-loss-recovery-analyzer/Cargo.toml --all-targets -- -D warnings
```
