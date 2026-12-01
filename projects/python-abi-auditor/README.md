# Python Native Extension ABI Auditor

`python-abi-auditor` inspects wheel ZIP metadata and native extension headers without importing packages, loading shared libraries, or executing artifact code. It reports filename tag compatibility, WHEEL metadata disagreement, ELF/PE format and architecture, and declared native dependencies missing from the target library set.

The target is a JSON object, for example:

```json
{"python":"3.11","abi":"cp311","platform":"manylinux_2_17_x86_64","architecture":"x86_64","os":"linux","libraries":["libc.so.6"]}
```

Run with `python -m python_abi_auditor path/to/package.whl --target target.json`. The CLI prints one compact, key-sorted JSON report to stdout and returns 0 for a clean audit, 1 for findings, or 2 for invalid invocation/input. Findings include a stable rule identifier, severity, message, and source file. Unsupported or malformed native formats are explicit findings.

Archive size, member count, and uncompressed member size are bounded. Defaults are 100 MiB, 10,000 members, and 32 MiB per member; override them with `--max-archive-bytes`, `--max-members`, and `--max-member-bytes`. ELF dynamic dependencies are read from bounded program segments and PE imports from bounded section RVAs. This is static inspection, not a complete platform loader simulation; target library names are supplied by the caller.

Development checks: `python -m pytest`, `ruff check .`, and `mypy python_abi_auditor`.
