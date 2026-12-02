# Regex Complexity Auditor

This Rust command-line tool parses a deliberately small regular-expression language and performs structural analysis. It never compiles or executes a pattern and never tests a pattern against supplied text. Findings indicate risk in backtracking-style engines. The state estimate is a deterministic structural proxy, not a formal complexity bound for any particular engine.

## Supported syntax

Patterns are ASCII byte-oriented. The parser supports ASCII literals, the escapes `\\d`, `\\D`, `\\w`, `\\W`, `\\s`, `\\S`, `\\t`, `\\n`, `\\r`, `\\f`, escaped metacharacters, dot, `^` and `$`, bracket character classes, capturing parentheses, concatenation, `|`, and greedy `*`, `+`, `?`, `{m}`, `{m,n}`, and `{m,}` quantifiers. Numeric escapes such as `\\1` are treated as backreferences and reported as risky. Character classes are consumed as a unit, including escaped closing brackets.

Nesting is limited to 64 groups, repetition bounds are limited to 256, pattern length is limited to 8192 bytes, and the syntax tree is limited to 4096 nodes. Invalid syntax and unsupported syntax produce `invalid` with a byte offset and no estimate. Exceeded work or estimate bounds produce `resource_limit`. Lookarounds, non-capturing or named groups, inline flags, lazy quantifiers, and engine-specific extensions are outside the subset.

## Analysis

The analyzer reports nested repetition, repeated groups that can repartition input, overlapping alternatives with the same detectable leading token, and numeric backreferences. Each finding includes a stable code, severity, explanatory message, source span, witness structure, and remediation hint. Spans are zero-based, half-open byte offsets into the ASCII pattern.

A Thompson-style NFA state proxy counts concatenated atom states, alternative branch states and split states, and repetition expansion based on the maximum bound or required minimum plus one loop state for an unbounded repeat. Estimates above the fixed one-million proxy limit return `resource_limit` and a null estimate. Backreferences return `unknown` because they are outside regular automaton modeling. Other valid patterns within the limit return `estimated` and an integer estimate. The estimate is intended for comparing structural growth, not predicting a specific engine's exact DFA or runtime state count.

## Use

Run from this directory with `cargo run --offline -- [file]`. Without a file argument, the CLI reads standard input. It analyzes one pattern per input line and emits one compact JSON object per line. The checked-in corpus can be exercised with:

```sh
cargo run --offline -- tests/fixtures/corpus.txt
```

Each output object has `pattern`, `status`, `estimated_states`, and `findings` fields. `estimated_states` is an integer or `null`. A finding contains `code`, `severity`, `message`, `span` (`start` and `end`), `witness`, and `remediation`. Parse errors also contain `error_offset` and `error`. `unknown` and `resource_limit` both return a null estimate.
