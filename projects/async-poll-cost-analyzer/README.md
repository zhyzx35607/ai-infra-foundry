# Async Poll Cost Analyzer

This runtime-neutral JSONL analyzer reconstructs task polling and wake behavior, ranks tasks with inexpensive diagnostic proxies, and emits deterministic JSON.

Build and verify offline with `cargo test --offline` and `cargo clippy --offline --all-targets -- -D warnings`. Run `cargo run --offline -- fixtures/wake-storm.jsonl` (or pass `-` for stdin). Limits are adjustable with `--max-bytes`, `--max-line-bytes`, `--max-events`, `--max-tasks`, and `--max-timestamp-ns`.

## Event schema, version 1

Every line is one JSON object with required fields `version` (integer, currently `1`), `timestamp_ns` (unsigned monotonic nanoseconds), `task` (nonempty UTF-8 identifier up to 256 bytes), and `event`. Unknown fields are rejected. Event variants:

* `{"event":"create"}` starts the task lifetime.
* `{"event":"poll_start"}` and `{"event":"poll_end","progress":true|false}` delimit a poll. `progress` is an explicit producer-supplied proxy; it does not claim semantic future completion.
* `{"event":"wake"}` signals readiness; repeated wakes before the next poll count as redundant.
* `{"event":"park"}` records a task yielding/sleeping between polls.
* `{"event":"complete"}` closes the task lifetime.

The required common fields are combined with each variant, for example: `{"version":1,"timestamp_ns":42,"task":"worker-1","event":"poll_end","progress":false}`. Timestamps must be globally nondecreasing, which permits direct merge of executor streams with a shared clock. Ingestion is bounded by total bytes, bytes per line, event count, task count, and a configurable timestamp ceiling. The CLI reads its input once and the library also offers a bounded parser.

The analyzer rejects events before create, duplicate create, nested or unmatched polls, wake/park/completion during a poll, duplicate park, events after completion, backward or excessive timestamps, missing poll ends, malformed JSON, and unsupported versions. Tasks need not end in `complete`, since partial captures are useful; a poll may not be left open.

Each task report includes poll count and total poll time, wake-to-poll delay samples, redundant wake count, no-progress poll count, and gaps between consecutive poll end/start boundaries. A gap of at least 1 ms contributes to the hot-task score. Score is `10 * redundant wakes + 2 * no-progress polls + 3 * gaps >= 1ms`; this ranking heuristic is deliberately transparent, not a correctness or performance verdict. Reports sort by score descending, poll time descending, then task id ascending. Aggregate p50/p95/p99 use nearest-rank quantiles (`ceil(p*n)`), with zero for empty samples.

`fixtures/healthy.jsonl` models productive polls and normal parking. `fixtures/wake-storm.jsonl` models repeated wakes and polls without progress; the storm task should rank first. Reports contain no wall-clock metadata and are stable for identical input bytes.
