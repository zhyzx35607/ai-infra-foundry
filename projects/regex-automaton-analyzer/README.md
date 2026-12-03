# Regular-Expression Automaton Analyzer

This bounded analyzer parses a documented regular-expression subset, builds a Thompson NFA, and explores reachable DFA subsets before a pattern is deployed. It reports exact NFA state and transition counts and either an exact DFA subset count or a lower bound when a configured limit stops expansion.

## Supported syntax

The parser accepts UTF-8 literals, concatenation, alternation with `|`, capturing groups, and character classes. Groups affect the recognized language only. Capture values are not modeled. Character classes support ranges and a leading `^` for complement, as in `[a-z]` and `[^0-9]`.

Quantifiers are `*`, `+`, `?`, `{m}`, `{m,n}`, and `{m,}`. A backslash before a non-alphanumeric character makes that character literal. The supported control escapes are `\n`, `\r`, `\t`, `\0`, and `\xHH` with two hexadecimal digits. Other alphanumeric escapes, dot, anchors, lookaround, inline flags, backreferences, and lazy or possessive quantifier modifiers are reported as unsupported syntax with zero-based UTF-8 byte offsets.

Malformed expressions include a parse-error byte offset. Unsupported constructs produce a report without automaton counts, because their semantics are outside the documented subset.

## Bounds and estimates

Patterns are limited to 16 KiB, group nesting to 256, each repetition bound to 256, and Thompson NFAs to 50,000 states. Character partitioning and subset expansion also have fixed work budgets. These limits keep parsing and analysis bounded even when a pattern requests large repetition expansions.

The DFA estimator partitions Unicode scalar values by the NFA character-edge signatures, so overlapping and negated character classes retain their exact symbolic behavior. It includes the empty subset when a character can transition to no NFA state. `states` is the number of subsets retained. When expansion discovers a new subset beyond `--state-cap`, it stops immediately and reports `lower_bound` as at least one more than the cap. A complete result has an exact count.

The subset estimate measures automaton state growth. It does not predict backtracking-engine runtime on a particular input.

## Run

```sh
cargo run --offline --manifest-path projects/regex-automaton-analyzer/Cargo.toml -- '(a|b)*a(a|b){7}'
cargo run --offline --manifest-path projects/regex-automaton-analyzer/Cargo.toml -- --state-cap 16 '(a|b)*a(a|b){7}'
```

The CLI emits one deterministic JSON object on stdout. Use `--pattern REGEX` when an option-like pattern needs an explicit value, or `--` before a positional pattern beginning with `-`. The default DFA state cap is 4,096. The accepted range is 1 through 1,000,000.

## Verify

```sh
cargo test --manifest-path projects/regex-automaton-analyzer/Cargo.toml --offline
cargo clippy --manifest-path projects/regex-automaton-analyzer/Cargo.toml --offline --all-targets --all-features -- -D warnings
```
