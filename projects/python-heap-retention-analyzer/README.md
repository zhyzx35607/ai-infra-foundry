# Python Heap Snapshot Retention Analyzer

An offline, bounded analyzer for object reachability and type-level heap growth. A snapshot is UTF-8 JSON with format `python-heap-snapshot-v1`:

```json
{
  "format": "python-heap-snapshot-v1",
  "roots": ["root"],
  "objects": [
    {"id": "root", "type": "builtins.dict", "size": 64},
    {"id": "item", "type": "app.Record", "size": 128}
  ],
  "references": [{"from": "root", "to": "item"}],
  "truncated": false,
  "allocations": {"app.Record": 4},
  "frees": {"app.Record": 2}
}
```

`objects` contains unique string IDs, fully qualified type labels, and non-negative shallow byte sizes. `references` are directed owning/reference edges. `roots` lists known live roots. Reference targets absent from `objects` are accepted as incomplete edges and reported; missing sources are invalid. The optional event maps report allocation/free events for the capture interval, so the report keeps that churn distinct from the retained-object set. Snapshot-level `truncated` explicitly marks incomplete capture.

Run with `python -m python_heap_retention_analyzer.cli SNAPSHOT.json`; use `--previous OLD.json` to compare snapshots and `--select OBJECT_ID` to include a shortest root-to-object path. `--max-bytes`, `--max-records`, `--max-nodes`, and `--max-edges` bound input and traversal. Output is deterministic JSON. Retained totals include only objects reachable from known roots; traversal limits and missing graph data are reflected in `complete` and `diagnostics.uncertainty`.
