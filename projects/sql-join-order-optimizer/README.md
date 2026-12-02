# SQL Join Order Optimizer

A standalone deterministic join-order searcher. It validates explicit relation schemas and statistics, applies per-column filter selectivities, estimates inner-join cardinality, and chooses hash or nested-loop operators using configurable CPU, memory, row-width, and spill assumptions.

Run `cargo run --offline --manifest-path projects/sql-join-order-optimizer/Cargo.toml -- projects/sql-join-order-optimizer/fixtures/skewed.json` or pipe one JSON query to stdin. The JSON input contains `relations` (`name`, `rows`, `columns` mapping names to `ndv`, optional `filters`), `joins` (`left`, `left_key`, `right`, `right_key`, `selectivity`), optional `projection`, `hardware`, and `search` settings. Omitted hardware values default to 64 MiB memory, 100-byte rows, unit hash CPU per row, nested-loop CPU cost 4 per pair, and spill multiplier 3.

Graphs within `dp_relation_limit` use subset dynamic programming. Larger graphs use deterministic bounded beam search with `beam_width` and `max_expansions`; if the cap prevents reaching a complete state, the best partial state is completed in relation order and the result marks `search_truncated`. Output includes the chosen tree with per-operator cost, cardinality, memory and spill fields, competing full-plan summaries, disconnected components, expansion counts, and warnings. Disconnected components are combined as cross joins with selectivity 1.0.

Behavioral fixtures cover skewed filters, disconnected graphs, and bounded search. Repeated invocation on identical input produces byte-identical JSON.
