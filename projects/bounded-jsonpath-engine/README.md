# Bounded JSONPath Engine

A dependency-free Python engine for a deliberately limited JSONPath language. It supports `$` roots, dotted and quoted child keys, array indexes, wildcards, slices, and bounded filters. Recursive descent and arbitrary script expressions are not part of the language.

Run extraction from a JSONL file or standard input:

```sh
python -m bounded_jsonpath --query '$.items[*].name' --input records.jsonl
cat records.jsonl | python -m bounded_jsonpath --query '$.items[*].name'
```

Each non-empty input line produces one JSON output line containing its source line number and ordered `matches`. Invalid JSON, invalid query/evaluation input, and budget exhaustion produce a JSON error record and processing continues. The CLI returns status 1 if any input record failed and 2 for query or input setup errors.

Resource limits are explicit and apply independently to each document:

```sh
python -m bounded_jsonpath --query '$.items[?(@.price < 20)]' \
  --max-depth 64 --max-results 500 --max-filter-steps 10000
```

Use `--explain` to emit the parsed operations and active budget values without reading records. Defaults are depth 128, 10,000 results, and 100,000 filter steps. Limit violations are reported as typed per-record errors.

Run checks from this directory with `python -m pytest` and `ruff check .`.
