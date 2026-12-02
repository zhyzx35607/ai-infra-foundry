# Linux Process Exposure Auditor

An offline analyzer for captured process-security metadata. It never inspects the running host and needs no elevated privileges. Snapshot JSON uses the strict `linux-process-exposure/v1` schema. Each process provides a PID, name, capability sets (`permitted`, `effective`, `inheritable`, `bounding`, `ambient`), namespace identifiers, and UID mapping ranges. Unknown or unavailable metadata is represented as `null` or an omitted optional field. An empty set is distinct from unavailable metadata.

```sh
PYTHONPATH=projects/linux-process-exposure-auditor python3 -m linux_process_exposure_auditor.cli analyze --snapshot projects/linux-process-exposure-auditor/fixtures/exposed.json
PYTHONPATH=projects/linux-process-exposure-auditor python3 -m linux_process_exposure_auditor.cli diff --before projects/linux-process-exposure-auditor/fixtures/base.json --after projects/linux-process-exposure-auditor/fixtures/exposed.json
PYTHONPATH=projects/linux-process-exposure-auditor python3 -m unittest discover -s projects/linux-process-exposure-auditor/tests -v
ruff check projects/linux-process-exposure-auditor
```

Use `-` as a snapshot path to read standard input. Analysis findings include stable rule IDs, severity, evidence paths, confidence, and unknown-state annotations. Diff reports introduced and removed exposure findings. Capability rules currently call out effective `CAP_SYS_ADMIN`, `CAP_SYS_PTRACE`, `CAP_SYS_MODULE`, `CAP_SYS_RAWIO`, `CAP_NET_ADMIN`, `CAP_NET_RAW`, and `CAP_DAC_OVERRIDE`; namespace rules identify host user/pid/mount combinations with relevant capabilities. This is an explainable metadata heuristic, not a proof of exploitability or a replacement for kernel policy inspection.
