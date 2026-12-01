# SLO-aware KV-cache placement simulator

This offline Python simulator compares first-fit placement with best-fit placement and priority-based preemption. Workloads define GPU pools, pinned block reservations, model-specific KV block sizes, arrival times, prompt and output lengths, priorities, and a latency budget. Traces are bounded to 100,000 arrivals.

The simulator reserves prompt blocks at admission and grows output allocation one block at a time, applying pressure and possible preemption at each growth step. Requests complete at their modeled token-completion time. The priority policy may preempt lower-priority active requests when a higher-priority arrival or growth step cannot fit. Admission failures distinguish total-capacity exhaustion from fragmentation where no single pool can accommodate the request. Growth failures are reported separately.

Run the deterministic benchmark and tests with the Python standard library:

```sh
python3 projects/inference-kv-cache-planner/planner.py benchmark
python3 -m unittest discover -s projects/inference-kv-cache-planner/tests
python3 -m py_compile projects/inference-kv-cache-planner/planner.py
```

JSON output compares both policies against the identical checked-in trace and reports admission failures by reason, utilization, external fragmentation, preemptions, recomputation cost, modeled latency, and SLO violations.
