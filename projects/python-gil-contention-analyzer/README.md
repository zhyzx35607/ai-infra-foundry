# Python GIL contention trace analyzer

This tool reads bounded JSONL traces of Python thread and GIL events. It reconstructs CPU-running, runnable, blocked, GIL-wait, and GIL-hold intervals, then reports wait, hold, blocking, overlap, and code-region metrics per thread. This separates time spent waiting for the GIL from ordinary blocking so a trace can help identify whether CPU work is serialized or threads are waiting on I/O or another external condition.

## Trace schema

Each line is a UTF-8 JSON object. Schema version 1 accepts only the following fields:

- `schema_version`: integer `1`.
- `timestamp_ns`: unsigned 64-bit nanosecond timestamp. Timestamps should be monotonic; regressions are diagnosed. Reconstruction uses a stable timestamp sort, retaining input order for equal timestamps.
- `thread_id`: unsigned 64-bit thread identifier.
- `event`: one of `thread_start`, `thread_end`, `run`, `runnable`, `scheduled`, `acquire`, `release`, or `blocked`.
- `code_region`: optional string up to 512 characters. An `acquire` event labels its GIL wait and the hold that follows it, for example with a function or operation name.

`thread_start` introduces a thread as runnable. `run` and `scheduled` begin an interval in which it is executing on a CPU; `runnable` ends that interval while leaving it eligible to run. `blocked` ends running or runnable activity, releases any held GIL, and marks ordinary blocking such as I/O. A later `run`, `scheduled`, `runnable`, or `acquire` event ends the blocked interval. `acquire` records a GIL acquisition attempt and starts a run interval if no scheduler state is active; `release` ends GIL ownership. If the GIL is available, acquisition is immediate; otherwise the thread waits until it can take ownership or its wait is interrupted by blocking or thread exit. `thread_end` closes the thread's remaining intervals.

Open intervals at end of input are closed at the last observed timestamp and marked incomplete in diagnostics. Malformed rows are skipped. The parser diagnoses invalid timestamps, unsupported schema versions, duplicate JSON keys, unknown fields, malformed JSON, and oversized records while limiting bytes, event count, record size, and diagnostic count.

Example trace:

```jsonl
{"schema_version":1,"timestamp_ns":100,"thread_id":7,"event":"thread_start"}
{"schema_version":1,"timestamp_ns":105,"thread_id":7,"event":"run"}
{"schema_version":1,"timestamp_ns":110,"thread_id":7,"event":"acquire","code_region":"worker.parse"}
{"schema_version":1,"timestamp_ns":180,"thread_id":7,"event":"release"}
{"schema_version":1,"timestamp_ns":200,"thread_id":7,"event":"blocked"}
```

## Output and usage

The summary JSON includes observed trace duration and process totals, followed by sorted per-thread totals, wait/hold percentiles, code-region attribution, reconstructed intervals, and diagnostics. Owner `overlap_ns` is the union of its GIL hold time with one or more queued acquisition attempts; each waiter receives its own overlapping wait duration. The process overlap total counts both owner and waiter thread-nanoseconds. `gil_acquisitions_per_second` counts granted GIL ownership intervals per observed second; it is a lock-throughput proxy, not application work throughput because the schema carries no completed-work counter. The optional timeline export writes one JSON object per reconstructed interval.

From the repository root:

```sh
PYTHONPATH=projects/python-gil-contention-analyzer python3 -m python_gil_contention_analyzer.cli projects/python-gil-contention-analyzer/trace.jsonl --timeline timeline.jsonl
```

Omit the trace path or pass `-` to read standard input. The CLI writes the summary to standard output and diagnostics to its JSON `diagnostics` field. Ingestion defaults to 16 MiB and 1,000,000 events, with a 64 KiB maximum record size and 100 diagnostics. Use `--max-bytes`, `--max-events`, `--max-record-bytes`, and `--max-diagnostics` to configure these bounds. Reaching a byte or event limit marks the input as truncated and emits a diagnostic. For a standalone install, run `python3 -m pip install -e projects/python-gil-contention-analyzer` and then `gil-trace TRACE.jsonl --timeline timeline.jsonl`.

Run verification from the repository root:

```sh
python3 -m pytest projects/python-gil-contention-analyzer/tests
ruff check projects/python-gil-contention-analyzer
```
