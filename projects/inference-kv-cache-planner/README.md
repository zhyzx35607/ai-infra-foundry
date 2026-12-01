# SLO-aware KV-cache placement simulator

This offline Python simulator compares first-fit placement with best-fit placement and priority-based preemption. Workloads define GPU pools, pinned block reservations, model-specific KV block sizes, arrival times, prompt and output lengths, priorities, and a latency budget. Traces are bounded to 100,000 arrivals.

The simulator advances a discrete event clock through arrivals, output block growth, and completions. It reserves prompt blocks at admission, then requests another KV block whenever generated tokens cross a block boundary. Under pressure the priority policy may evict the lowest-priority active sequence; evicted work contributes recomputation cost and its elapsed plus recomputation latency is checked against the SLO budget. Completed sequences are checked against the same budget. Admission failures distinguish total-capacity exhaustion from fragmentation where no single pool can accommodate the request. Growth failures are reported separately.

Run the deterministic benchmark and tests with the Python standard library:

```sh
python3 projects/inference-kv-cache-planner/planner.py benchmark
python3 -m unittest discover -s projects/inference-kv-cache-planner/tests
python3 -m py_compile projects/inference-kv-cache-planner/planner.py
```

JSON output compares both policies against the identical checked-in trace and reports admission failures by reason, utilization, external fragmentation, preemptions, recomputation cost, modeled latency, and SLO violations.
