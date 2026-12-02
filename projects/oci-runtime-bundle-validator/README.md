# OCI Runtime Bundle Validator

Offline validator for an OCI runtime `config.json`. It parses bounded JSON, checks structural essentials and cross-field consistency, and reports isolation risks with stable JSON paths.

```sh
cargo run --locked -- --bundle ./bundle
cargo run --locked -- --config ./config.json --policy ./policy.json --fail-on-findings
cargo test --locked
cargo clippy --all-targets -- -D warnings
```

Policy format: `{"overrides":{"writable-rootfs":"info"}}`. Overrides apply by rule id to findings whose path stays attached to the result; structural errors remain errors. Output is one deterministic JSON object. Configurations are limited to 4 MiB and policies to 1 MiB. Invalid or oversized input exits 2; `--fail-on-findings` exits 2 when errors remain.
