# Inference microbatch simulator

This standard-library Python package models one inference worker as a deterministic discrete-event queue. It supports fixed-window, maximum-wait, and size-triggered batches, per-request deadlines, cancellation events, and configurable batch service-time models. No server, model weights, or accelerator is required.

## Run

From this directory, run `python -m inference_microbatch_sim.cli run fixtures/reference.jsonl`. Each non-empty JSONL line is an independent scenario and produces one canonical JSONL report. `generate --seed 17 --count 1000` writes a reproducible Poisson-arrival workload. Use `--output PATH` to write either command's output to a file.

Schema version 1 scenario records have `requests`, `cancellations`, `policy`, and `service_model` fields. Request times are seconds. Deadlines are absolute timestamps. A cancellation marks a request canceled when it occurs before completion. Cancellation after dispatch does not preempt a running batch. Equal-time cancellations take effect before dispatch and completion. Policies use `fixed_window` with `window`, `maximum_wait` with `max_wait`, or `size_triggered` with `max_wait` as its upper bound. Every policy accepts `max_batch_size`. Service models support a fixed batch overhead plus per-request and per-work costs.

## Verification

Run project tests with `python -m pytest` and lint with `ruff check .` when Ruff is installed. Replay a fixture with the same CLI command twice and compare output bytes to verify deterministic reports. Reports expose request accounting, completed-request latency percentiles, deadline misses, worker utilization, queue peak, and batch-size distribution.
