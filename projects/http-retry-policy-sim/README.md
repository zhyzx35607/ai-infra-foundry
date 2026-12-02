# HTTP retry and hedging policy simulator

A deterministic discrete-event simulator for comparing HTTP client policies under latency variation, transient failures, deadlines, and finite server capacity. The simulator models requests as arrivals into a shared FIFO server queue. Retries use exponential backoff and a selected jitter strategy; optional hedges create a parallel attempt after a threshold. A retry budget limits extra attempts, and non-idempotent requests cannot be duplicated.

## Run

From this directory, run the reproducible comparison scenario:

```sh
cargo run --release -- scenarios/benchmark.jsonl
```

The input is JSONL: the first record is a scenario, followed by one policy record per comparison. The CLI emits one JSON object per policy, suitable for piping into `jq` or saving as JSONL. The scenario fixes its random seed, workload size, deadline, server count/capacity, mean service latency, and transient failure probability.

The benchmark compares a no-retry baseline, budgeted exponential retries with full jitter, and a lower-threshold hedge policy. `retry_budget` is the maximum fraction of the original workload available as extra attempts (rounded down), shared across retries and hedges, so amplification is capped at `1 + retry_budget`. Hedge attempts consume this same budget. Set `idempotent` to `false` to disable retries and hedges for unsafe operations.

Results include latency percentiles for completed requests, deadline success, attempts per logical request / request amplification, queue pressure, and terminal failure categories. Events at the same simulated time are processed deterministically; deadlines are resolved before completions at that timestamp, so a completion exactly at its deadline is late.

## Input fields

Scenario records use `seed`, `requests`, `deadline_ms`, `servers`, `capacity`, `latency_mean_ms`, and `failure_rate`. Policies use `name`, `max_retries`, `base_backoff_ms`, `max_backoff_ms`, `jitter` (`none`, `full`, or `equal`), `retry_budget`, `idempotent`, and `hedge_after_ms` (zero disables hedging). Retry delay doubles per retry until the cap; full jitter samples uniformly from zero to that delay, while equal jitter samples from half the delay to the full delay.
