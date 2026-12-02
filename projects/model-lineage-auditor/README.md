# Model Lineage Auditor

An offline static auditor for model-card claims and local artifact provenance. Records are JSON objects in one bundle. The auditor links artifact and evaluation records by `sha256:` digest, checks canonical content digests, reports missing references, duplicate digest declarations, and provenance cycles, then compares card framework, license, dataset, and evaluation claims with linked records. It never loads model weights or contacts external services.

## Bundle format

The bundle has `schema_version: "1.0"`, a `model_cards` array, an `artifacts` array, and an `evaluations` array. See `schemas/v1/` for standalone versioned schemas. Artifact and evaluation digests are SHA-256 over compact UTF-8 JSON with keys sorted and the `digest` property omitted. Each record may supply a stable bundle-relative `path` for evidence output. Artifacts carry `inputs` digest references and optional software `dependencies` with name, version, and digest.

## Run

From this directory, run `python -m model_lineage_auditor.cli fixtures/valid.json` or `python -m model_lineage_auditor.cli fixtures/inconsistent.json`. The CLI emits sorted JSON findings with stable `MLA-*` identifiers, evidence paths, severity, and summary. Exit status is 0 when no error-level findings remain, 1 when errors are found, and 2 for invalid input. `--min-severity` accepts `info`, `warning`, or `error`.

Run offline checks with `python -m pytest` and strict lint with `ruff check .`.
