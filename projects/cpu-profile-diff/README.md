# cpu-profile-diff

A bounded command-line comparator for folded CPU profiles (`frame;frame count`). It reads two profiles and emits JSON containing the largest positive absolute regressions, normalized deltas, records that exist on only one side, and malformed-input diagnostics.

```text
cargo run --offline -- baseline.folded candidate.folded --top 20 --min-delta 5 --min-relative 0.10
```

The parser limits each input line to 16 KiB, stack depth to 256 frames, and accepted sample totals to one billion per profile. Invalid records are reported and skipped; later lines are still parsed. Counts are interpreted as samples, and frame/path totals are inclusive. Function rows use `function:` keys; root-to-frame prefixes use `path:` keys. Relative delta is `(candidate - baseline) / baseline`; it is absent for new symbols. Normalized delta compares each attributed total as a fraction of its profile's accepted sample total. Regressions sort by absolute delta, then normalized delta, then stable symbol key. `--min-delta` and `--min-relative` filter positive regression rows. JSON diagnostics preserve source line numbers.
