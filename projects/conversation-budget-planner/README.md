# Conversation Budget Planner

A deterministic, offline Python package and CLI for selecting conversation segments within a model context budget. It makes no model calls and has no runtime dependencies.

Run a JSON plan with:

```sh
PYTHONPATH=projects/conversation-budget-planner python3 -m conversation_budget_planner projects/conversation-budget-planner/fixtures/recency.json
```

Input is a single JSON object containing `context_tokens` and `segments`. Segment IDs are unique; `turn` defaults to input position. `role: "system"` and `mandatory: true` are mandatory. Optional segment fields are `tokens`, `pinned`, nonnegative `priority`, and a caller-supplied `summary`. A top-level `token_costs` map overrides segment costs; use `<segment-id>:summary` for a summary cost. Missing costs use `ceil(character_count / fallback_chars_per_token)`, with a minimum of one token. The estimator can be replaced in an embedding runtime by supplying costs returned by its tokenizer.

Policy fields are `recency_turns` (zero disables recency protection), `whole_turns` (default true makes selection atomic per turn), `overflow` (`error`, the default, or `retain_mandatory` to report an explicit over-budget plan), and `fallback_chars_per_token`. Selection order is mandatory, pinned, newest-in-window, then priority; ties are resolved deterministically. Within a tier, newer turns precede older ones. A turn is selected only if all its segments fit. If an optional segment or atomic turn cannot fit in full and every member has a supplied summary, the planner admits the summaries when their combined cost fits. In `retain_mandatory` mode all mandatory content is retained even when it exceeds budget; optional content is then omitted.

The JSON result includes retained and omitted IDs in input order, estimated totals, overflow, and a per-segment machine-readable reason and action (`retain`, `summary`, or `omit`). Each decision includes `selected_text` for retained content, including the caller-supplied summary when the action is `summary`. It reports effective and original costs for summarized segments. Summaries remain caller-owned content, so the planner never invents one. Input is bounded to 4 MiB by default and 1,000 segments; segment text and summary text are capped at 1,000,000 characters each.

Run checks from the repository root:

```sh
python3 -m pytest -q projects/conversation-budget-planner/tests
python3 -m compileall -q projects/conversation-budget-planner
```
