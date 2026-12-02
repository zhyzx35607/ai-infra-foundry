# Tokenizer Vocabulary Auditor

An offline command-line tool for comparing tokenizer vocabulary revisions. It
reports token-ID changes, additions and removals, merge-table changes,
normalization mismatches, and compatibility that cannot be established from
missing metadata.

The UTF-8 JSON interchange schema and report semantics are documented in
[`FORMAT.md`](FORMAT.md). The reader applies limits before decoding JSON and
validates uniqueness and metadata consistency.

Run from this directory with Python 3.10 or newer.

```sh
python -m tokenizer_vocab_auditor.cli --json old.json new.json
```

The command exits with status 1 for breaking changes, 0 for warnings,
indeterminate metadata, or compatibility, and 2 for invalid input or limits.
Use `--max-tokens`, `--max-merges`, and `--max-file-bytes` to tighten resource
bounds for a particular audit.

Run the offline test suite with `python -m pytest`.
