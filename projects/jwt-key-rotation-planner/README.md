# JWT Signing-Key Rotation Planner

Offline Rust tool for checking key rotation timing. It accepts planned key activation and retirement times, token lifetime, verifier refresh delay, and clock skew. It handles schedule metadata only and never accepts key material or credentials.

Times are signed integer Unix seconds. A key is eligible for signing on the half-open interval `[activates_at, retires_at)`. The planner checks that a retiring key remains scheduled through the next key's activation plus token lifetime and skew. It also reports gaps with no active key and stale-verifier trust beyond that safe-removal horizon. Findings are ordered deterministically and include the contributing schedule values.

```sh
cargo run --manifest-path projects/jwt-key-rotation-planner/Cargo.toml -- projects/jwt-key-rotation-planner/fixtures/safe-overlap.json
cargo run --manifest-path projects/jwt-key-rotation-planner/Cargo.toml -- projects/jwt-key-rotation-planner/fixtures/premature-retirement.json --json
```

Input is one strict JSON object with `token_lifetime_seconds`, `verifier_refresh_seconds`, `clock_skew_seconds`, and a `keys` array. Each key has an identifier and activation and retirement Unix timestamps. The report's numeric ranges are half-open `[start, end)` intervals in Unix seconds. This is a schedule analysis only. It does not inspect tokens, keys, or credentials.
