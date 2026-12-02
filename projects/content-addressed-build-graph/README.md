# Content-addressed build graph

Evaluate a declarative task graph against a content snapshot without running task commands. Each task key is a SHA-256 digest over its command, sorted declared input names and contents, and sorted dependency IDs and keys. A `previous` map of task IDs to prior keys enables reuse; missing or changed keys invalidate descendants. Output order, reasons, cycle paths, and JSON serialization are deterministic.

Manifest example:

```json
{
  "tasks": [
    {"id":"compile", "command":"rustc src.rs", "inputs":["src.rs"]},
    {"id":"package", "command":"tar app", "dependencies":["compile"]}
  ],
  "snapshot": {"src.rs":"source bytes"},
  "previous": {}
}
```

Run `cargo run --manifest-path projects/content-addressed-build-graph/Cargo.toml -- manifest.json`; omit the path to read the manifest from stdin. The engine treats commands as opaque strings and never executes them. Snapshot values are UTF-8 strings, while paths are logical names supplied by the manifest. It reports invalid references and cycles before evaluating any task.
