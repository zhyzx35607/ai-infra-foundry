# RAG Evidence Selector

A deterministic passage post-processor that maximizes relevance-weighted subtopic coverage under a token budget. Coverage combines independent passage strengths as `1 - product(1 - strength)`. Greedy selection chooses the largest marginal objective gain per token, with passage ID as a stable tie-breaker. The objective subtracts a configurable quadratic redundancy penalty.

Each JSONL input line is a request with `subtopics`, `passages`, `token_budget`, and optional `redundancy_penalty`. Every passage has an ID, text, relevance in `[0,1]`, positive token cost, and a map of subtopic strengths in `[0,1]`. The output includes selected IDs, aggregate coverage, and a decision record for every input passage.

Run with `cargo run --manifest-path projects/rag-evidence-selector/Cargo.toml --offline`. Run the seeded comparison with `cargo run --manifest-path projects/rag-evidence-selector/Cargo.toml --offline -- benchmark 524`. The benchmark reports coverage fraction and token usage for coverage-greedy and relevance-first policies.
