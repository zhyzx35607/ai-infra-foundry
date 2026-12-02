# Regex Complexity Auditor

A bounded structural auditor, not a matcher. It never executes patterns on input. Input is one regex per line; output is one deterministic JSON object per line. Run `cargo run --offline -- [file]` or pipe patterns on stdin.

Subset: ASCII literals, escaped literals/classes (`\\d`, `\\w`, etc.), dot, anchors, character classes, capturing groups, alternation, concatenation, `* + ?`, and `{m}`, `{m,n}`, `{m,}`. Numeric backreferences are recognized as risky. Lookarounds, flags, named groups, lazy quantifiers, Unicode literals, and engine-specific extensions are unsupported. Nesting is capped at 64 and repetition bounds at 256. Invalid patterns return `invalid`; growth estimates can return `resource_limit` with unknown states. State estimates are conservative structural proxies, not formal bounds for a particular engine.
