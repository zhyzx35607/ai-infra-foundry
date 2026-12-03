"""Bounded source analysis for Python attribute resolution."""

from __future__ import annotations

import ast
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class Location:
    file: str
    line: int
    column: int
    end_line: int
    end_column: int


@dataclass
class Symbol:
    name: str
    kind: str
    location: Location
    data_descriptor: bool = False
    non_data_descriptor: bool = False
    detail: str = ""


@dataclass
class ClassInfo:
    name: str
    location: Location
    bases: list[str] = field(default_factory=list)
    symbols: dict[str, Symbol] = field(default_factory=dict)
    dynamic_getattribute: bool = False
    dynamic_getattr: bool = False
    dynamic_mutation: bool = False


def _location(node: ast.AST, filename: str) -> Location:
    return Location(filename, getattr(node, "lineno", 1), getattr(node, "col_offset", 0) + 1,
                    getattr(node, "end_lineno", getattr(node, "lineno", 1)),
                    getattr(node, "end_col_offset", getattr(node, "col_offset", 0)) + 1)


def _expr_name(node: ast.AST) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        parent = _expr_name(node.value)
        return f"{parent}.{node.attr}" if parent else node.attr
    return ""


class Analyzer:
    def __init__(self, source: str, filename: str, max_depth: int) -> None:
        self.source = source
        self.filename = filename
        self.max_depth = max_depth
        self.classes: dict[str, ClassInfo] = {}
        self._class_nodes: list[ast.ClassDef] = []
        self.findings: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, Any]] = []

    def run(self, tree: ast.Module) -> dict[str, Any]:
        self._index(tree)
        self._classify_descriptor_instances()
        self._resolve_bases()
        for class_node in (node for node in ast.walk(tree) if isinstance(node, ast.ClassDef)):
            info = self.classes.get(class_node.name)
            if info:
                self._inspect_class(class_node, info)
        symbols = [self._symbol_json(info, symbol) for info in self.classes.values()
                   for symbol in info.symbols.values()]
        return {
            "file": self.filename,
            "classes": [{"name": item.name, "location": asdict(item.location),
                         "bases": item.bases, "mro": self._mro(item.name),
                         "dynamic_getattribute": item.dynamic_getattribute,
                         "dynamic_getattr": item.dynamic_getattr,
                         "dynamic_mutation": item.dynamic_mutation}
                        for item in sorted(self.classes.values(), key=lambda value: value.name)],
            "symbols": sorted(symbols, key=lambda item: (item["location"]["line"], item["name"])),
            "findings": sorted(self.findings, key=lambda item: (item["location"]["line"],
                                                                 item["kind"], item["message"])),
            "diagnostics": sorted(self.diagnostics, key=lambda item: item["line"]),
        }

    def _index(self, tree: ast.Module) -> None:
        for node in ast.walk(tree):
            if not isinstance(node, ast.ClassDef):
                continue
            self._class_nodes.append(node)
            info = ClassInfo(node.name, _location(node, self.filename),
                             [_expr_name(base) for base in node.bases])
            for statement in node.body:
                if isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    decorators = {_expr_name(value).rsplit(".", 1)[-1] for value in statement.decorator_list}
                    setter = statement.name in {"__set__", "__delete__"}
                    getter = statement.name == "__get__"
                    symbol = Symbol(statement.name, "method", _location(statement, self.filename),
                                    data_descriptor=getter and setter,
                                    non_data_descriptor=getter and not setter,
                                    detail="property" if "property" in decorators else "method")
                    if "property" in decorators:
                        symbol.kind = "property"
                        symbol.data_descriptor = True
                    info.symbols[statement.name] = symbol
                    if statement.name == "__getattribute__":
                        info.dynamic_getattribute = True
                    if statement.name == "__getattr__":
                        info.dynamic_getattr = True
                elif isinstance(statement, (ast.Assign, ast.AnnAssign)):
                    targets = statement.targets if isinstance(statement, ast.Assign) else [statement.target]
                    value = statement.value
                    kind = "slot" if any(isinstance(target, ast.Name) and target.id == "__slots__" for target in targets) else "class_attribute"
                    if kind == "slot" and value:
                        names: list[str] = []
                        if isinstance(value, (ast.List, ast.Tuple, ast.Set)):
                            names = [elt.value for elt in value.elts if isinstance(elt, ast.Constant) and isinstance(elt.value, str)]
                        elif isinstance(value, ast.Constant) and isinstance(value.value, str):
                            names = [value.value]
                        for name in names:
                            info.symbols[name] = Symbol(name, "slot", _location(statement, self.filename), True)
                    else:
                        for target in targets:
                            if isinstance(target, ast.Name):
                                info.symbols[target.id] = Symbol(target.id, kind, _location(statement, self.filename))
            self.classes[node.name] = info
        for info in self.classes.values():
            has_get = "__get__" in info.symbols
            has_set = "__set__" in info.symbols or "__delete__" in info.symbols
            if has_get:
                protocol = info.symbols["__get__"]
                protocol.data_descriptor = has_set
                protocol.non_data_descriptor = not has_set
        for node in ast.walk(tree):
            if isinstance(node, (ast.Call, ast.Assign, ast.AnnAssign, ast.AugAssign, ast.Delete)):
                dynamic = isinstance(node, ast.Call) and _expr_name(node.func).rsplit(".", 1)[-1] in {"setattr", "delattr"}
                dynamic |= isinstance(node, ast.Assign) and any(isinstance(target, ast.Subscript) for target in node.targets)
                dynamic |= isinstance(node, (ast.AnnAssign, ast.AugAssign)) and isinstance(node.target, ast.Subscript)
                dynamic |= isinstance(node, ast.Delete) and any(isinstance(target, ast.Subscript) for target in node.targets)
                if dynamic:
                    location = _location(node, self.filename)
                    # Associate mutations in a class method with that class; module-level
                    # mutations remain visible as findings without tainting unrelated classes.
                    parent_class = next((candidate for candidate in self._class_nodes
                                         if candidate.lineno <= getattr(node, "lineno", 0)
                                         and getattr(node, "end_lineno", 0) <= candidate.end_lineno), None)
                    if parent_class:
                        self.classes[parent_class.name].dynamic_mutation = True
                    self._finding(location, "unsupported_dynamic_mutation",
                                  "dynamic attribute mutation prevents a complete static lookup model",
                                  "low", [location])

    def _resolve_bases(self) -> None:
        for info in self.classes.values():
            unresolved = [base for base in info.bases if base not in self.classes and base not in {"object"}]
            for base in unresolved:
                self.diagnostics.append({"line": info.location.line,
                                         "message": f"base {base!r} is outside the indexed source"})

    def _classify_descriptor_instances(self) -> None:
        for node in self._class_nodes:
            info = self.classes[node.name]
            for statement in node.body:
                if not isinstance(statement, (ast.Assign, ast.AnnAssign)) or statement.value is None:
                    continue
                value_name = _expr_name(statement.value.func) if isinstance(statement.value, ast.Call) else ""
                descriptor_class = self.classes.get(value_name)
                if not descriptor_class:
                    continue
                has_get = "__get__" in descriptor_class.symbols
                has_setter = "__set__" in descriptor_class.symbols or "__delete__" in descriptor_class.symbols
                if not has_get:
                    continue
                targets = statement.targets if isinstance(statement, ast.Assign) else [statement.target]
                for target in targets:
                    if isinstance(target, ast.Name) and target.id in info.symbols:
                        symbol = info.symbols[target.id]
                        symbol.non_data_descriptor = not has_setter
                        symbol.data_descriptor = has_setter
                        symbol.kind = "descriptor"

    def _mro(self, name: str, seen: tuple[str, ...] = (), depth: int = 0) -> list[str]:
        if depth > self.max_depth or name in seen or name not in self.classes:
            return [name] if name in self.classes else []
        bases = [base for base in self.classes[name].bases if base in self.classes]
        sequences = [self._mro(base, seen + (name,), depth + 1) for base in bases]
        sequences.append(list(bases))
        merged: list[str] = []
        while any(sequences):
            sequences = [sequence for sequence in sequences if sequence]
            candidate = next((seq[0] for seq in sequences
                              if all(seq[0] not in other[1:] for other in sequences)), None)
            if candidate is None:
                self.diagnostics.append({"line": self.classes[name].location.line,
                                         "message": f"inconsistent MRO for class {name!r}"})
                return [name]
            merged.append(candidate)
            for sequence in sequences:
                if sequence and sequence[0] == candidate:
                    sequence.pop(0)
        return [name, *merged]

    def resolve(self, class_name: str, attribute: str, access: str = "instance") -> dict[str, Any]:
        if access not in {"instance", "class"}:
            raise ValueError("access must be 'instance' or 'class'")
        if class_name not in self.classes:
            return {"class": class_name, "attribute": attribute, "access": access,
                    "resolved": False, "trace": [], "uncertain": True}
        mro = self._mro(class_name)
        trace = [{"class": owner, "present": attribute in self.classes[owner].symbols}
                 for owner in mro]
        owner = next((owner for owner in mro if attribute in self.classes[owner].symbols), None)
        symbol = self.classes[owner].symbols[attribute] if owner else None
        decision = "missing"
        if symbol:
            decision = "class_attribute"
            if access == "instance":
                decision = "data_descriptor" if symbol.data_descriptor else "class_attribute"
        descriptor = self._descriptor_class(owner, symbol) if symbol and owner else (False, False)
        if symbol and access == "instance" and descriptor[0]:
            decision = "data_descriptor"
        elif symbol and access == "instance" and descriptor[1]:
            decision = "non_data_descriptor"
        return {"class": class_name, "attribute": attribute, "access": access,
                "resolved": symbol is not None, "owner": next((owner for owner in mro
                    if attribute in self.classes[owner].symbols), None),
                "kind": symbol.kind if symbol else None, "decision": decision,
                "trace": trace, "uncertain": any(self.classes[item].dynamic_getattribute for item in mro)}

    def _descriptor_class(self, owner: str, symbol: Symbol) -> tuple[bool, bool]:
        """Return data/non-data status for an instance of a locally indexed class."""
        if symbol.kind != "descriptor":
            return symbol.data_descriptor, symbol.non_data_descriptor
        # The stored declaration location lets us find its RHS and descriptor type.
        for node in self._class_nodes:
            if node.name != owner:
                continue
            for statement in node.body:
                if getattr(statement, "lineno", -1) != symbol.location.line:
                    continue
                value = statement.value if isinstance(statement, ast.AnnAssign) else (
                    statement.value if isinstance(statement, ast.Assign) else None)
                if isinstance(value, ast.Call):
                    descriptor = self.classes.get(_expr_name(value.func))
                    if descriptor:
                        data = "__set__" in descriptor.symbols or "__delete__" in descriptor.symbols
                        return data, "__get__" in descriptor.symbols and not data
        return symbol.data_descriptor, symbol.non_data_descriptor

    def _inspect_class(self, node: ast.ClassDef, info: ClassInfo) -> None:
        inherited: dict[str, list[Symbol]] = {}
        for base in info.bases:
            for ancestor in self._mro(base):
                for name, symbol in self.classes[ancestor].symbols.items():
                    inherited.setdefault(name, []).append(symbol)
            base_node = next((item for item in self._class_nodes if item.name == base), None)
            if base_node:
                for member in base_node.body:
                    if isinstance(member, (ast.FunctionDef, ast.AsyncFunctionDef)):
                        decorators = {_expr_name(value).rsplit(".", 1)[-1] for value in member.decorator_list}
                        has_setter = any(isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef))
                                         and child.name in {"__set__", "__delete__"}
                                         for child in base_node.body)
                        inherited.setdefault(member.name, []).append(
                            Symbol(member.name, "property" if "property" in decorators else "method",
                                   _location(member, self.filename), "property" in decorators,
                                   member.name == "__get__" and not has_setter))
        for name, symbol in info.symbols.items():
            if inherited.get(name):
                self._finding(symbol.location, "mro_override",
                              f"{name!r} overrides an attribute inherited through the class MRO", "medium",
                              [symbol.location, inherited[name][0].location])
        for attribute in inherited:
            direct_bases = [base for base in info.bases if attribute in self.classes[base].symbols]
            if len(direct_bases) > 1 and attribute not in info.symbols:
                self._finding(info.location, "ambiguous_mro_lookup",
                              f"{attribute!r} is declared by multiple direct bases; C3 order selects {direct_bases[0]!r}",
                              "medium", [self.classes[base].symbols[attribute].location for base in direct_bases])
        for statement in ast.walk(node):
            if isinstance(statement, (ast.Assign, ast.AnnAssign, ast.AugAssign)):
                targets = statement.targets if isinstance(statement, ast.Assign) else [statement.target]
                for target in targets:
                    if isinstance(target, ast.Attribute) and isinstance(target.value, ast.Name) and target.value.id == "self":
                        descriptor_owner = next((owner for owner in self._mro(info.name)
                                                 if target.attr in self.classes[owner].symbols), None)
                        descriptor = (self._descriptor_class(descriptor_owner,
                                      self.classes[descriptor_owner].symbols[target.attr])
                                      if descriptor_owner else (False, False))
                        if descriptor[0]:
                            self._finding(_location(statement, self.filename), "shadowed_descriptor",
                                          f"instance assignment to {target.attr!r} is mediated by a data descriptor",
                                          "high", [_location(statement, self.filename), self.classes[descriptor_owner].symbols[target.attr].location])
                        elif descriptor[1]:
                            self._finding(_location(statement, self.filename), "descriptor_shadowing",
                                          f"instance assignment to {target.attr!r} shadows a non-data descriptor",
                                          "high", [_location(statement, self.filename), self.classes[descriptor_owner].symbols[target.attr].location])
            elif isinstance(statement, ast.Call) and _expr_name(statement.func).endswith("setattr") and len(statement.args) >= 3:
                if isinstance(statement.args[0], ast.Name) and statement.args[0].id == "self":
                    self._finding(_location(statement, self.filename), "dynamic_instance_assignment",
                                  "dynamic setattr may shadow a class attribute or descriptor", "low",
                                  [_location(statement, self.filename)])
            elif isinstance(statement, ast.Attribute) and isinstance(statement.value, ast.Name) and statement.value.id == "self":
                if info.dynamic_getattribute:
                    self._finding(_location(statement, self.filename), "dynamic_lookup",
                                  f"lookup of {statement.attr!r} is affected by custom __getattribute__", "medium",
                                  [_location(statement, self.filename)])
                elif info.dynamic_getattr:
                    self._finding(_location(statement, self.filename), "dynamic_lookup",
                                  f"missing lookup of {statement.attr!r} may be supplied by __getattr__", "low",
                                  [_location(statement, self.filename)])

    def _lookup(self, name: str, attribute: str) -> Symbol | None:
        for owner in self._mro(name):
            symbol = self.classes[owner].symbols.get(attribute)
            if symbol:
                return symbol
        return None

    def _finding(self, location: Location, kind: str, message: str, confidence: str,
                 evidence: list[Location]) -> None:
        self.findings.append({"kind": kind, "message": message, "confidence": confidence,
                              "location": asdict(location), "evidence": [asdict(item) for item in evidence]})

    @staticmethod
    def _symbol_json(owner: ClassInfo, symbol: Symbol) -> dict[str, Any]:
        return {"class": owner.name, "name": symbol.name, "kind": symbol.kind,
                "data_descriptor": symbol.data_descriptor,
                "non_data_descriptor": symbol.non_data_descriptor,
                "location": asdict(symbol.location)}


def analyze_source(source: str, filename: str = "<string>", max_depth: int = 12) -> dict[str, Any]:
    try:
        tree = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return {"file": filename, "classes": [], "symbols": [], "findings": [],
                "diagnostics": [{"line": exc.lineno or 1, "column": exc.offset or 0,
                                 "message": f"syntax error: {exc.msg}"}]}
    return Analyzer(source, filename, max(1, max_depth)).run(tree)


def query_source(source: str, class_name: str, attribute: str, access: str = "instance",
                 filename: str = "<string>", max_depth: int = 12) -> dict[str, Any]:
    tree = ast.parse(source, filename=filename)
    analyzer = Analyzer(source, filename, max(1, max_depth))
    analyzer._index(tree)
    analyzer._classify_descriptor_instances()
    analyzer._resolve_bases()
    return analyzer.resolve(class_name, attribute, access)


def scan_paths(paths: list[str | Path], max_depth: int = 12, max_files: int = 1000) -> dict[str, Any]:
    files: set[Path] = set()
    diagnostics: list[dict[str, Any]] = []
    for value in paths:
        path = Path(value)
        if path.is_dir():
            for candidate in sorted(path.rglob("*.py")):
                if len(files) >= max_files:
                    diagnostics.append({"line": 1, "file": str(path), "message": f"file limit ({max_files}) reached"})
                    break
                files.add(candidate.resolve())
        elif path.suffix == ".py":
            files.add(path.resolve())
        if len(files) >= max_files:
            break
    results = []
    for path in sorted(files)[:max_files]:
        try:
            results.append(analyze_source(path.read_text(encoding="utf-8"), str(path), max_depth))
        except OSError as exc:
            diagnostics.append({"line": 1, "file": str(path), "message": str(exc)})
    return {"results": results,
            "findings": [dict(file=result["file"], **finding) for result in results for finding in result["findings"]],
            "diagnostics": diagnostics + [dict(file=result["file"], **item)
                                          for result in results for item in result["diagnostics"]]}
