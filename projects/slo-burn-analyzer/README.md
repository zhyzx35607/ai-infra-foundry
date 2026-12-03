# SLO Burn Analyzer

`slo-burn-analyzer` replays timestamped good/bad count deltas and reports
multi-window error-budget burn intervals without a metrics backend.

The SLI configuration accepts `disjoint_good_bad_counts`: every input record's
`good` and `bad` counts are disjoint, and the denominator is their sum. Counts
are aggregated into fixed event-time buckets. A rolling burn rate is
`(bad / (good + bad)) / (1 - target)`. A breach requires both configured fast
and slow burn thresholds to hold at the same evaluation boundary. The
depletion field estimates how long a fresh, full SLO-period budget would last
if the observed slow-window burn continued.

Each JSONL input row has this shape:

```json
{"timestamp_ms":1710000000000,"good":999,"bad":1}
```

The config is JSON and includes the SLI semantics, target, window widths,
evaluation interval, thresholds, accounting period, allowed lateness, and
policies. See [`fixtures/config.json`](fixtures/config.json) for a complete
example. Both windows must be integer multiples of the evaluation interval.
The slow window is capped at one million evaluation buckets, allowed lateness
is capped so finish can flush within 100,000 buckets, and a single watermark
advance is capped at 100,000 buckets. These limits prevent a large timestamp
jump from producing unbounded replay output or monopolizing the process.
The analyzer advances a watermark from the maximum timestamp seen minus the
allowed lateness. Events for already finalized buckets are either dropped and
reported on stderr or rejected, according to `late_event_policy`.

`missing_data_policy` applies when a complete rolling window has zero counted
events: `skip` emits no rate and cannot breach, `treat_as_healthy` emits a zero
rate, and `treat_as_breach` emits a no-data breach without inventing counts or
a burn rate. Startup waits for a full slow-window horizon from the first input
bucket. Replay finish flushes through the last event bucket and closes any
active interval.

Run a replay with:

```sh
cargo run --manifest-path projects/slo-burn-analyzer/Cargo.toml -- \
  --config projects/slo-burn-analyzer/fixtures/config.json \
  --input projects/slo-burn-analyzer/fixtures/sustained-burn.jsonl
```

The CLI writes one compact JSON object per completed breach interval. Healthy
replays produce no output lines. The fixtures cover healthy traffic, sustained
burn, a filtered short spike, and an accepted out-of-order event.
