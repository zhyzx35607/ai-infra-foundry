# kernel-trace-reducer

Streaming reducer for Chrome Trace Event JSONL. It accepts complete (`X`) events and matched begin/end (`B`/`E`) pairs, normalizes timestamps to microseconds, and writes a single machine-readable JSON report to stdout. Trace timestamps default to Chrome's microsecond convention. Process and thread IDs are retained in interval output. Metadata records without a `ph` field are ignored.

```sh
cargo run --release --offline --manifest-path Cargo.toml -- --max-record-bytes 1048576 --max-events 2000000 trace.jsonl
cat trace.jsonl | cargo run --release --offline --manifest-path Cargo.toml -- --timestamp-unit ns
```

Limits default to 1 MiB per record, 500,000 event records, 64 JSON nesting levels, and 1,000 retained diagnostics. The parser reads one line at a time and drains oversized lines without retaining them. Memory use is bounded by the record cap plus O(max-events) interval, pair-matching, metadata, aggregate, and output state. The diagnostic cap bounds malformed-input reporting too, with additional dropped diagnostics counted in the report. Diagnostics include line numbers and classify malformed JSON, oversized records, nesting and event limits, invalid intervals, and unmatched pairs.

The report aggregates durations by event name, computes time with concurrency above one and peak interval concurrency, and calculates a deterministic maximum-duration chain of non-overlapping intervals. Ties resolve by sorted interval order. This chronological chain is useful as a trace-level critical-path approximation when explicit dependency edges are unavailable.

## Large-input verification

The following generates 500,000 complete events, then replays the same file twice. Each record is 73 bytes or smaller. With the defaults, retained event state is bounded at 500,000 events. This Linux release-build run reached 161 MiB peak RSS per replay. Actual use varies with kernel-name diversity, matched-event stacks, and critical-path output. The event and diagnostic caps are the controlling memory bounds. Compare reports byte-for-byte and compare the small fixture against its exact expected values.

```sh
python3 - <<'PY' > /tmp/kernel-trace-large.jsonl
for i in range(500_000):
    print('{"name":"kernel","ph":"X","pid":1,"tid":2,"ts":%d,"dur":3}' % (i * 3))
PY
cargo run --release --offline --manifest-path Cargo.toml -- /tmp/kernel-trace-large.jsonl > /tmp/report-a.json
cargo run --release --offline --manifest-path Cargo.toml -- /tmp/kernel-trace-large.jsonl > /tmp/report-b.json
cmp /tmp/report-a.json /tmp/report-b.json
```

The small `fixtures/reference.jsonl` fixture has three intervals, total aggregated duration 9 µs, time with concurrency above one of 3 µs, peak concurrency 2, and critical-path duration 6 µs (`A` then `C`).
