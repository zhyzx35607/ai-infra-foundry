# Python Bytecode Auditor

This package audits a deliberately bounded JSON representation of bytecode. It
never constructs, imports, or executes Python code objects. The input schema is
an object with exactly three keys: `version` (`"3.10"` or `"3.11"`),
`bytecode` (hex encoding of opcode/one-byte-operand pairs), and `constants` (a
JSON array). Each instruction occupies two bytes, so reported offsets and
jump destinations are byte offsets. This synthetic encoding makes boundary
validation explicit and is not a claim to parse `.pyc` files or native CPython
wordcode.

The explicit profiles in `src/bytecode_auditor/opcodes.py` contain only the
listed opcodes. Unknown opcodes fail with an error. Relative operands are in
two-byte instruction units. Python 3.10 absolute targets are byte offsets.
Input is limited to one megabyte and 65,536 instructions. Output includes
decoded instructions, basic blocks, successor block offsets, reachable entry
stack depths, and underflow or inconsistent-merge diagnostics.

Run from this directory with `PYTHONPATH=src python -m bytecode_auditor.cli
fixtures/valid_branch.json`. The installed command is `bytecode-auditor`.

The profiles intentionally use a documented subset with fixed stack effects.
They do not model all CPython stack behavior, exception tables, inline cache
widths, or version-specific conditional-pop variants beyond the listed names.
