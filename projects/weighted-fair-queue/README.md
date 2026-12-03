# Weighted Fair Queue

`weighted-fair-queue` is an in-memory Rust scheduling kernel for multi-tenant
work. It combines weighted virtual finish times with deficit round robin,
priority aging, completion deadlines, cancellation tokens, and bounded
admission. It uses caller-defined integer time and cost units and has no
storage-service dependency.

The scheduler first selects the next request within each tenant by effective
priority, earliest deadline, and arrival order. Aging adds one priority point
per configured interval. Across tenants, it selects the eligible request with
the lowest virtual finish time; deficit round robin delays work whose cost is
larger than the tenant's current weighted deficit. A finish tag is committed
only when a request starts, so cancelled and expired requests do not reserve
fair share. This gives each tenant a weighted share while allowing
variable-cost requests. Priorities reorder work inside a tenant and do not let
one tenant bypass cross-tenant fairness.

Admission rejects the newest request when either queue bound is full. Rejected,
cancelled, and deadline-expired work is counted as dropped, with separate
counters for each reason. A zero DRR quantum is treated as one so positive-cost
work always makes progress. By default, a request is expired when its predicted
completion (`now + cost`) exceeds its deadline. Set
`drop_if_deadline_missed` to `false` to dispatch late work and record its
lateness instead. Cancellation is cooperative: a cloned `CancellationToken`
can be cancelled from any thread, and the scheduler removes the request on its
next enqueue or dequeue operation.

## JSONL simulator

Run `cargo run --manifest-path projects/weighted-fair-queue/Cargo.toml --bin wfq-sim -- input.jsonl`.
With no path, the CLI reads JSONL from standard input.
Each line is one event. Configure the scheduler once, register tenants, and
then provide arrivals:

```jsonl
{"type":"config","workers":2,"capacity":32,"per_tenant_capacity":16,"quantum":4}
{"type":"tenant","tenant":"alpha","weight":2}
{"type":"tenant","tenant":"beta","weight":1}
{"type":"arrival","at":0,"id":"a1","tenant":"alpha","cost":4,"priority":1,"deadline":20}
{"type":"arrival","at":0,"id":"b1","tenant":"beta","cost":2,"priority":0,"deadline":30,"cancel_at":null}
```

Arrival times, service costs, deadlines, and cancellation times use the same
integer unit. The simulator supports concurrent workers, assigns completion
events deterministically when times tie, and emits a JSON report with the
dispatch trace, job outcomes, per-tenant latency percentiles, dropped-work
counters, and the weighted Jain service index. The index compares each
tenant's served cost after division by its configured weight; 1.0 means equal
weighted shares.

## Library use

Create a `Scheduler` with a `SchedulerConfig`, register tenants with positive
weights, and enqueue `Request<T>` values. Each `dequeue(now)` returns a
`Dispatch<T>` or `None` when no request is eligible. Queue bounds apply only to
pending requests, not work already dispatched to workers. `snapshot(now)`
reports the oldest current wait per tenant as well as cumulative service,
lateness, cancellation, expiration, rejection, and starvation wait metrics.

Run the behavioral suite and strict lint checks with:

```sh
cargo test --manifest-path projects/weighted-fair-queue/Cargo.toml
cargo clippy --manifest-path projects/weighted-fair-queue/Cargo.toml --all-targets -- -D warnings
```
