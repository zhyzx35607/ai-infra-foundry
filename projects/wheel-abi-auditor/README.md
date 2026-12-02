# Wheel ABI Auditor

`wheel-abi-auditor` inspects Python wheel ZIP metadata and native binary headers without importing or executing wheel contents. It reports filename/WHEEL compatibility tags, `Requires-Python` and `Requires-Dist` declarations, native object formats, architectures, and linked libraries. Its JSON report uses schema version `1` and deterministic finding order.

Create a deployment target document:

```json
{
  "python": "3.11",
  "abi": "cp311",
  "platform": "manylinux_2_17_x86_64",
  "architecture": "x86_64",
  "os": "linux",
  "libraries": ["libc.so.6", "libstdc++.so.6"]
}
```

Run `python -m wheel_abi_auditor package.whl --target target.json` from this project directory, or install the project and use `wheel-abi-auditor`. Exit status is `0` when no error-severity finding was identified, `1` when the report identifies an error, and `2` for command/target input errors. Warnings include native dependencies absent from the supplied target library set; declared Python dependencies are included in the report but are not resolved offline.

ZIP input is bounded by archive size, member count, per-member and total expanded size, and compression ratio. Traversal paths, encrypted members, and symlinks are rejected. Defaults can be lowered or raised with `--max-archive-bytes`, `--max-members`, and `--max-member-bytes`.

The parser recognizes ELF, thin Mach-O, and PE headers. It does not validate complete platform policy such as glibc symbol versions, macOS deployment target, Windows API-set resolution, or transitive dependency closure. Use the findings as static deployment evidence rather than a substitute for testing on the target runtime.
