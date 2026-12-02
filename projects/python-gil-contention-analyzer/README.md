# Python GIL contention trace analyzer

A bounded streaming JSONL analyzer that reconstructs runnable, blocked, GIL-wait, and GIL-hold intervals. It reports per-thread wait and hold totals and percentiles, GIL-hold overlap with other runnable threads, per-code-region attribution, and malformed-event diagnostics. Explicit `blocked` events remain distinct from time spent waiting for the GIL.

## Trace schema

Each line is one UTF-8 JSON object. Schema version 1 accepts these fields:

- `schema_version`: integer `1`.
- `timestamp_ns`: unsigned 64-bit nanosecond timestamp. Input may arrive out of timestamp order. The analyzer diagnoses regressions and uses a stable timestamp sort for reconstruction.
- `thread_id`: unsigned 64-bit thread identifier.
- `event`: one of `thread_start`, `thread_end`, `acquire`, `release`, `runnable`, `scheduled`, or `blocked`.
- `code_region`: optional string of up to 512 characters. On `acquire`, it attributes the subsequent wait and GIL hold to a code region such as a function or operation name.

`acquire` denotes a GIL acquisition attempt, and `release` ends ownership. `runnable` and `scheduled` indicate that the thread can run. `blocked` indicates ordinary blocking, such as an I/O wait, and ends a current runnable or ownership interval. `thread_end` closes open thread intervals. Missing final events are closed at the last observed timestamp and reported as incomplete.

Example trace:

```jsonl
{"schema_version":1,"timestamp_ns":100,"thread_id":7,"event":"thread_start"}
{"schema_version":1,"timestamp_ns":110,"thread_id":7,"event":"acquire","code_region":"worker.parse"}
{"schema_version":1,"timestamp_ns":180,"thread_id":7,"event":"release"}
{"schema_version":1,"timestamp_ns":200,"thread_id":7,"event":"blocked"}
```

## Run

From the repository root:

```sh
PYTHONPATH=projects/python-gil-contention-analyzer python3 -m python_gil_contention_analyzer.cli projects/python-gil-contention-analyzer/trace.jsonl --timeline timeline.jsonl
```

For module imports and direct CLI execution from the project directory, install the package with `python3 -m pip install -e projects/python-gil-contention-analyzer`, then run `gil-trace TRACE.jsonl --timeline timeline.jsonl`. Use `-` or omit the trace path to read standard input. The summary is deterministic JSON on standard output. The optional timeline is JSONL with one reconstructed interval per row. Ingestion defaults to 16 MiB, 1,000,000 events, and a 64 KiB record size. Adjust input bounds with `--max-bytes` and `--max-events`.

Run verification from the repository root:

```sh
python3 -m pytest projects/python-gil-contention-analyzer/tests
ruff check projects/python-gil-contention-analyzer
```
