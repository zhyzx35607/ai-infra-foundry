# MCP Capability Manifest Compiler

Compile local JSON capability manifests into a deterministic invocation catalog before loading tools into an agent runtime. The compiler uses no network services and refuses invalid, ambiguous, incompatible, or unsafe declarations.

Manifest version 1 has `manifest_version`, `server`, `version`, and `tools`. Each tool provides a bounded JSON object `input_schema` and a transport: `stdio` with a safe command identifier and argument list, or `http` with an HTTPS URL that contains no credentials. Tool identifiers are ASCII letters, digits, dots, underscores, or hyphens. Tool IDs are qualified as `server.tool`.

```sh
cargo run --offline -- compile fixtures/weather-v1.json fixtures/calendar.json
cargo run --offline -- compile fixtures/weather-v1.json fixtures/weather-conflict.json
```

Successful output is compact JSON with invocations sorted by qualified ID and a SHA-256 digest over the normalized invocation array. Failures emit JSON diagnostics to stdout and exit with status 1. Malformed invocation structures, unknown manifest fields, unsupported manifest versions, schema mismatches, duplicate identifiers, and conflicting server versions are rejected.
