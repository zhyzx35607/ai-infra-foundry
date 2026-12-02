# Go escape report auditor

Parse `go build -gcflags='all=-m=2'` output, attribute escape diagnostics to source coordinates and the latest `# function` heading, and compare compiler runs.

```sh
cargo test --manifest-path projects/go-escape-report-auditor/Cargo.toml
cargo run --manifest-path projects/go-escape-report-auditor/Cargo.toml -- --baseline fixtures/baseline.txt --current fixtures/current.txt --json
```

The parser supports common `escapes to heap`, `moved to heap`, and `leaking param` records in compiler diagnostics of the form `file.go:line:column: message`. Unrecognized or malformed escape records are retained as line-numbered diagnostics. Comparison keys sites by file, coordinates, and function; changed reasons or expressions appear as `changed`.
