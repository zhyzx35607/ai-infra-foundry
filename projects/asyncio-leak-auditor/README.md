# Asyncio Task Leak and Hang Analyzer

`asyncio-leak-auditor` reads versioned JSONL task-lifecycle events in file order and reports running orphan tasks, tasks that fail without an observed exception, and tasks still running after cancellation. State storage is bounded by the configured task and event limits, and each input line has an independent byte limit.

## Event schema

Every event has `version: 1` and a `type`. Task events use a stable `task` identifier. Supported types are:

- `create` with optional `parent` and `name`
- `await` with an existing `target` task and optional source `site`
- `cancel` with optional source `site`
- `complete`
- `exception` with optional `message`
- `observe` with optional `target`, defaulting to the event's task
- `shutdown` with a `phase`

Creation establishes ancestry, await records the wait site and join relationship, and exception observation must occur after the target fails. Invalid ordering, unknown task references, unsupported versions, and malformed records fail with a line-specific input error.

## Usage

```sh
python -m venv "$TMPDIR/venv"
"$TMPDIR/venv/bin/pip" install -e .
asyncio-leak-auditor analyze trace.jsonl
asyncio-leak-auditor analyze --max-events 200000 --max-line-bytes 65536 trace.jsonl
asyncio-leak-auditor generate clean > clean.jsonl
asyncio-leak-auditor generate leak | asyncio-leak-auditor analyze
```

The analyzer emits a deterministic JSON report. Exit status is 0 when no diagnostics are present, 1 when diagnostics are reported, and 2 for invalid input or I/O errors. Synthetic scenarios include `clean`, `leak`, `cancellation`, and `exception`.
