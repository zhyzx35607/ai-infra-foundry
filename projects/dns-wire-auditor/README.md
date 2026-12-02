# DNS Wire Auditor

A bounded, offline DNS wire-format parser and response auditor. It performs no
network requests. The library parses headers, questions, and resource records,
validates A/AAAA RDATA lengths and record bounds, expands compression pointers
with cycle/depth protection, and reports suspicious response conditions.

Run `cargo run --manifest-path projects/dns-wire-auditor/Cargo.toml -- --fixtures`
to emit deterministic fixture packets as JSON lines. Pass a packet file (raw
wire bytes) or pipe bytes on stdin to emit one JSON packet/error object. The
`--max-packet`, `--max-records`, and `--max-pointer-depth` switches bound work.
Names report their original wire start and encoded byte span; expanded labels
do not affect those offsets.
