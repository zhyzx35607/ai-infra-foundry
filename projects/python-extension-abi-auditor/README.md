# Python Extension ABI Auditor

This tool audits wheel filenames, `WHEEL` metadata, and native extension member names without importing or executing extension binaries. It accepts either one deployment target or a JSON array of targets. Each target has `python` (major.minor), `abi`, `platform`, `architecture`, and `os` fields.

```json
{
  "python": "3.11",
  "abi": "cp311",
  "platform": "manylinux_2_17_x86_64",
  "architecture": "x86_64",
  "os": "linux"
}
```

Run `python -m python_extension_abi_auditor package.whl --target target.json` from this directory. The CLI emits a deterministic JSON report and exits `0` when every target is compatible, `1` when compatibility findings include an error, or `2` for invalid command or target input. Archive inspection is bounded by total archive size, member count, per-member expansion, total expansion, and compression ratio. Defaults can be adjusted using the `--max-*` options.

Compressed wheel tags are expanded as combinations. `abi3` tags match CPython targets with an `abi3` ABI at or above the tag's CPython minor-version floor. Native extension members are reported by filename only. This tool does not load binaries or claim complete runtime dependency or platform-policy validation.
