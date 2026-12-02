# Linux Process Exposure Auditor

An offline analyzer for captured Linux process security metadata. It reads only supplied JSON snapshots; it never probes `/proc`, changes namespaces, or requires privileges.

## Snapshot schema 1.0

The top level is `{"schema_version":"1.0","processes":[...]}`. Each process has an integer `pid`, optional `name`, a `capabilities` object containing arrays of capability names or Linux capability numbers (`effective`, `permitted`, `inheritable`, `bounding`, `ambient`), a `namespaces` object keyed by `user`, `mnt`, `pid`, `net`, `ipc`, `uts`, `cgroup`, and `time`, and `uid_map`, an array of `{inside,outside,length}` integer extents. A namespace value is a captured identity string/integer or `null`. Missing and malformed fields are reported as unknowns; they are not treated as empty sets. UID map extents must have positive lengths and non-overlapping inside and outside ranges. `schema/schema-v1.json` describes the machine-readable contract.

## Usage

From this directory, run `PYTHONPATH=. python3 -m exposure_auditor.cli snapshot.json` to inspect one capture, or `PYTHONPATH=. python3 -m exposure_auditor.cli after.json --against before.json` to compare captures. Output is deterministic JSON with rule IDs, severity, evidence JSON pointers, confidence labels, and explicit unknown-state annotations. `DIFF-CAP-ADD` marks newly effective host-relevant privileges as high severity; removals and other surface changes are separately attributed.

Run tests with `PYTHONPATH=. python3 -m pytest -q` and lint with `PYTHONPATH=. python3 -m ruff check exposure_auditor tests`.
