# Token Budget Planner

Deterministic admission of prompt segments under a model context budget. The library accepts tokenizer-produced token estimates, applies a per-model safety margin, and emits selected segments, rejection reasons, utilization, and replayable decision receipts.

Requests are JSON objects, one per input line. A request has an `id` and a `segments` array. Each segment has a unique `id`, `tokens`, optional `text`, integer `priority`, boolean `mandatory`, and optional `dependencies` containing segment IDs. Dependencies are admitted only when all prerequisites are admitted. Mandatory segments are retained when their combined estimate fits the available budget. Planning errors when they do not.

Run with `cargo run --manifest-path projects/token-budget-planner/Cargo.toml -- --model MODEL --context-tokens N [--safety-margin N] [--algorithm greedy|knapsack]`. Each JSONL request produces a JSONL plan. Greedy preserves input ordering. Knapsack orders optional segments by descending priority, then ascending token cost, then ID, providing a deterministic bounded-capacity heuristic.

`TokenizerEstimator` is the integration point for model-specific tokenization. Callers can estimate segment text before constructing requests. The planner uses the supplied estimate and checked arithmetic throughout budget accounting.
