# Heap Trace Lifetime Analyzer

Analyze allocation and free events from a JSONL trace without loading the trace into memory. Each allocation uses `type: "alloc"`, a unique live `id`, integer `timestamp` and non-negative integer `size`. Free events use `type: "free"`, the allocation `id`, and an integer `timestamp`. Optional allocation fields `stack` and `tag` support cohort attribution. Timestamps are nanoseconds and may be out of order, though a free cannot precede its allocation.

Run with `python -m heap_trace_lifetime trace.jsonl` or pipe a trace to `python -m heap_trace_lifetime`. Use `--malformed skip` to count and retain up to 100 diagnostics while skipping malformed records. `--group-by` accepts `size`, `stack`, or `tag`, and `--max-cohorts` bounds distinct cohort keys. Additional keys fold into `<other>`. Size cohorts use power-of-two ranges. Lifetime histograms use fixed half-open nanosecond ranges reported in the output. The result is one JSON summary containing peak and final live bytes, lifetime metrics, cohort summaries, remaining allocations, and diagnostics.

Run checks with `python -m pytest -q` and `ruff check heap_trace_lifetime tests`.
