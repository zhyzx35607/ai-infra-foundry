# pcap-flow-reassembler

Bounded offline classic-PCAP reader and TCP directional stream reconstruction. The reader supports Ethernet (DLT 1, including VLAN tags), raw IP (DLT 101), and Linux cooked v1 (DLT 113). It validates PCAP record lengths before allocation and limits record size, record count, and total capture size. The TCP decoder handles IPv4 TCP packets. IPv6 and fragmented IPv4 packets are currently skipped.

The reassembler uses first-seen bytes on overlap, records fully covered repeats as retransmissions, marks segments beginning behind the observed high sequence as out of order, and reports holes between retained sequence ranges. Per-flow, global-byte, and flow-count limits bound payload retention. Flow-count pressure evicts the least recently updated flow. Captured TCP data is emitted as JSON Lines with a summary and each directional stream's bytes in hexadecimal.

```sh
cargo run --manifest-path projects/pcap-flow-reassembler/Cargo.toml -- capture.pcap --output streams.jsonl
cargo test --manifest-path projects/pcap-flow-reassembler/Cargo.toml
```

Options include `--max-record`, `--max-flow-bytes`, and `--max-total-bytes`.
