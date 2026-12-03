# Python Heap Retention Differ

An offline analyzer for normalized heap snapshots. It reads JSON only and never imports or executes the analyzed application.

## Snapshot format

Version 1 is UTF-8 JSON with `format` equal to `python-heap-snapshot`, `version` equal to `1`, an optional list of root object IDs, and an `objects` array. Each object has a unique string `id`, non-empty `type` and allocation `site`, non-negative integer shallow `size` in bytes, and optional `refs` containing IDs of objects it references. References and roots must resolve. Limits are 32 MiB per file, 250,000 objects, and 1,000,000 edges.

```json
{"format":"python-heap-snapshot","version":1,"roots":["root"],"objects":[{"id":"root","type":"dict","size":64,"site":"app.py:10","refs":["item"]},{"id":"item","type":"list","size":40,"site":"app.py:20","refs":[]}]}
```

## Usage

Run `python -m heap_retention_differ before.json after.json --format json` with this directory on `PYTHONPATH`, or install the project and use `heap-retention-differ`. Identity defaults to the snapshot-local `id`. `--identity type,site` can match objects when IDs are unstable, and requires each selected key to be unique in both snapshots. Counts and churn bytes show allocation/removal activity separately from signed net growth. Retention estimates use graph dominators: an object contributes to a root only when every path from a declared root passes through that root object. The shortest path to each reached object is included. Snapshots without roots still receive growth summaries and an explicit diagnostic.

Fixtures cover churn, persistent growth, shared references, and invalid missing-edge references. Run the unittest and compileall commands from the repository root as shown in the project brief.
