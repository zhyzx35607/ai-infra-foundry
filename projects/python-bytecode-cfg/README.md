# Python Bytecode CFG Analyzer

`python-bytecode-cfg` builds control-flow graphs and summarizes possible
operand-stack depths for Python code objects. It reads bytecode and metadata
without executing the analyzed program. Nested function and class code objects
are included in a deterministic JSON report.

The package supports CPython 3.11 and later. Bytecode and compiled `.pyc` files
are interpreter-version-specific, so a `.pyc` input must match the running
interpreter.

## Usage

Analyze a source file. The CLI compiles it in memory and does not import or run
it.

```sh
python -m bytecode_cfg path/to/module.py
```

Analyze a compiled code object from a `.pyc` file.

```sh
python -m bytecode_cfg path/to/module.pyc
```

Use `--kind source` or `--kind pyc` when the input file does not use a `.pyc`
suffix. Output is sorted, indented JSON on standard output. Each entry in
`codes` identifies the nested code object's index path through its parent's
`co_consts` and contains the CFG and stack analysis for that code object.

The report records unsupported opcodes and malformed or inconsistent stack
joins as diagnostics rather than attempting to execute unknown instructions.
The analyzer bounds propagation across malformed control flow and reports
blocks whose stack depth cannot be determined.

## Development

Run checks from this directory with:

```sh
python -m pytest
ruff check .
mypy
```

The project targets Python 3.11 and later. Run the same checks on each
supported interpreter version because Python bytecode and stack-effect tables
change between releases.
