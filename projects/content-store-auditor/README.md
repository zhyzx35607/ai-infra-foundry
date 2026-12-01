# Content store auditor

Run `python3 auditor.py --store OBJECTS --manifest references.jsonl`. The auditor is read-only and emits a deterministic JSON report. Each nonblank manifest line is a JSON object with a `digest` string. Object files follow the two-character fanout convention `STORE/ab/cdef...`, where the concatenated path is the lowercase hex digest of the complete file content.

Supported standard-library algorithms are `sha1`, `sha256`, `sha512`, `blake2b`, and `blake2s`. Limits are configurable with `--max-objects`, `--max-manifest-entries`, `--max-manifest-bytes`, and `--max-object-bytes`. Invalid manifest records and unsafe store entries are reported in `malformed_paths`. Unreadable files and objects exceeding their byte limit are reported in `unreadable`.

Run offline tests with `python3 -m unittest -v` and strict lint with `python3 -m compileall -q auditor.py test_auditor.py`.
