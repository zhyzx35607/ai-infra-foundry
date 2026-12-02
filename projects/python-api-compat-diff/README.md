# Python API Compatibility Diff

This package compares public Python APIs by parsing `.py` source files with the
standard-library AST. It never imports or executes analyzed code. The extractor
records module-level declarations, public class methods, signatures,
annotations, defaults, decorators, explicit imports, and `__all__` export
evidence. Relative imports and resolvable star imports are represented as
re-exports with their target API details.

## Usage

```sh
python -m pip install -e .
python-api-compat-diff OLD_SOURCE_ROOT NEW_SOURCE_ROOT --pretty
```

The command writes deterministic JSON to standard output. `findings` contains
compatibility classifications and before/after evidence. `parse_errors` lists
files that could not be parsed, and `symbols` contains the extracted API
intermediate representations for both roots.

The extractor intentionally limits module-level discovery to declarations in
the source AST and direct public methods of public classes. It does not infer
runtime-generated attributes, evaluate dynamic `__all__`, follow arbitrary
imports outside either source root, or inspect function bodies for mutations.
