# Python Pickle Opcode Auditor

A bounded static triage tool for pickle byte streams. It parses opcodes and tracks an abstract stack and memo; it never calls Python, imports referenced globals, or deserializes objects. Findings describe structural behavior during unpickling and do not prove exploitability.

Run `cargo run --manifest-path projects/python-pickle-auditor/Cargo.toml -- [limits] [FILE|-]`. With no file or `-`, input is read from stdin. Output is deterministic JSON. Limits are configurable with `--max-bytes`, `--max-stack`, `--max-memo`, and `--max-ops`.

The reader supports common protocols through protocol 5 and reports unknown opcodes and unsupported protocol versions explicitly. It is a triage parser, not a replacement for a complete implementation of CPython's pickle virtual machine.
