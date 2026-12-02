# Regex Automaton Analyzer

This bounded analyzer estimates Thompson NFA size and reachable subset-construction DFA states before deployment. It does not match input strings.

## Supported syntax

The parser accepts UTF-8 literals, concatenation, `|`, capturing groups, character classes, escaped metacharacters, `\d`, `\w`, `\s` and their uppercase complements, `\n`, `\r`, `\t`, and `*`, `+`, `?`, `{m}`, `{m,n}`, `{m,}`. Repetition bounds are limited to 1,000 and patterns to 16 KiB. Dot, anchors, lookaround, backreferences, and other escapes produce unsupported-syntax diagnostics with UTF-8 byte offsets.

The DFA estimator treats all character-consuming transitions as one alphabet class. This yields a bounded structural estimate for the accepted grammar, rather than character-by-character language equivalence for overlapping classes.

## Run

```text
cargo run --offline -- '(a|b)*a(a|b){8}'
cargo run --offline -- --state-cap 16 '(a|b)*a(a|b){12}'
```

The CLI emits one deterministic JSON report. `dfa_states` is the number of discovered subsets. `cap_reached` indicates expansion stopped at the cap. Unsupported patterns have null NFA counts and list each unsupported construct and its source offset.

## Verify

```text
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
```
