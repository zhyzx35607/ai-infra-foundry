# Resource Admission Controller

This crate replays timestamped workload traces against a fixed resource capacity. Each request reserves accelerator memory, CPU, and host memory as one vector, plus one slot under its tenant's concurrency limit. A request either reserves every dimension or none of them. Reservations end on an explicit release or when their configured duration elapses.

Scheduling decisions are deterministic. `queue_order` selects `priority_fifo` (higher priorities first, then earlier enqueue times and trace order) or `fifo` (arrival order). The `queue` policy leaves running work in place. The `preempt` policy may displace active workloads with strictly lower priority; `preemption_victim_policy` selects `lowest_priority_first` or `oldest_first`, with stable tie-breaks. Every displacement names the requesting workload and uses reason `higher_priority_workload`. If eligible victims still cannot make the request fit, it leaves active reservations unchanged and applies the configured wait policy. `max_wait_ms: 0` rejects a request that cannot start immediately; a positive value permits it to wait.

Workload deadlines are absolute trace timestamps in milliseconds. A workload that arrives after its deadline is rejected, and queued work must start by its deadline. Durations and deadlines are checked as part of admission and trace replay. Resource requests above configured capacity, empty IDs or tenant names, zero durations, duplicate IDs, and backwards-moving trace timestamps are invalid input. IDs remain unique across the full replay, including after release, expiry, or rejection.

## Run

```sh
cargo run --offline --manifest-path projects/resource-admission-controller/Cargo.toml -- \
  --config projects/resource-admission-controller/config.example.json \
  --trace projects/resource-admission-controller/fixtures/seeded-multitenant.jsonl
```

The CLI reads trace lines from stdin when `--trace` is omitted or set to `-`. Use `--output PATH` to write the JSON report to a file; otherwise it is printed to stdout. `--help` lists the options.

The configuration is JSON. Resource quantities are integer MB for accelerator and host memory, and integer millicores for CPU. A tenant absent from `tenant_limits` has no configured concurrency cap.

```json
{
  "capacity": {
    "accelerator_mb": 16000,
    "cpu_millis": 16000,
    "host_memory_mb": 65536
  },
  "tenant_limits": {"interactive": 2, "batch": 1},
  "policy": {"kind": "preempt", "max_wait_ms": 5000},
  "queue_order": "priority_fifo",
  "preemption_victim_policy": "lowest_priority_first"
}
```

JSONL records use a tagged `op` field. Admission records contain a complete workload; releases identify a reservation; `advance` moves simulated time so duration and wait limits can expire without another admission.

```json
{"op":"admit","at_ms":0,"workload":{"id":"serve-1","tenant":"interactive","resources":{"accelerator_mb":6000,"cpu_millis":4000,"host_memory_mb":8192},"priority":10,"deadline_ms":1000,"duration_ms":30000}}
{"op":"release","at_ms":500,"id":"serve-1"}
{"op":"advance","at_ms":30000}
```

The report preserves decisions in trace order. Rejections and queued results include specific causes such as `resource_capacity`, `tenant_concurrency_limit`, `resource_capacity_and_tenant_concurrency_limit`, `earlier_work_pending`, and `deadline_expired`. Duration expiry, queue-wait expiry, queued-deadline expiry, and explicit release have separate outcomes, as do queued, rejected, and preempted workloads. The report includes final resource usage and normalized utilization fractions per resource, per-tenant admission/rejection counts, wait totals/means and admission shares, Jain fairness across tenants' admitted workload counts, and the overall mean wait. Tenants that submitted a workload but received no admission are included in fairness with a zero admission count.
