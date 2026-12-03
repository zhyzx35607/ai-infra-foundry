# Python Descriptor Analyzer

A dependency-free AST analyzer for Python attribute resolution. It indexes classes and source-ranged symbols, resolves bounded local inheritance, identifies properties, descriptor protocol methods, slots and class attributes, and reports likely resolution surprises with confidence and evidence locations. It does not execute analyzed code.

Run `python -m descriptor_analyzer.cli [--format json|text] [--max-depth N] [--max-files N] path.py` from this directory with `PYTHONPATH=.`. Resolve a query with `python -m descriptor_analyzer.cli --class Example --attribute value [--access instance|class] path.py`. Query JSON includes the C3 lookup trace, owner, descriptor decision, and uncertainty when custom `__getattribute__` changes the model. Tests run with `PYTHONPATH=. python3 -m pytest -q`, lint with `PYTHONPATH=. python3 -m ruff check descriptor_analyzer tests`, and type checking with `PYTHONPATH=. python3 -m mypy descriptor_analyzer`.

The analyzer models statically visible declarations and instance assignments. Dynamic metaclass behavior, imported bases, and arbitrary `__getattribute__` implementations are reported as uncertain where visible and are not executed.
