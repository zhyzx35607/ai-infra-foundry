"""A deliberately small AST analyzer; findings are estimates, never exploit proofs."""
import ast
import re

MAX_NODES = 20_000
MAX_PATTERN_LENGTH = 4_096
SOURCES = {"input", "recv", "read", "loads", "get", "argv"}
MATCHERS = {"match", "search", "fullmatch", "findall", "finditer", "sub", "split", "(...)"}
COMPILED = {"compile"}


def _name(node):
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        return node.attr
    return ""


def _risk(pattern):
    if not isinstance(pattern, str):
        return {"level": "unknown", "confidence": "low", "evidence": []}
    if len(pattern) > MAX_PATTERN_LENGTH:
        return {"level": "unknown", "confidence": "low", "evidence": ["pattern exceeds analysis bound"]}
    evidence = []
    # Nested quantifiers: a quantified group containing a quantifier.
    if re.search(r"\([^)]*[+*{][^)]*\)[+*{]", pattern):
        evidence.append("quantified group contains another repetition")
    # Approximate overlapping alternatives inside a repeated group.
    if re.search(r"\([^)]*\|[^)]*\)[+*{]", pattern):
        evidence.append("alternation occurs inside a repeated group")
    return {"level": "elevated" if evidence else "low", "confidence": "medium" if evidence else "low", "evidence": evidence}


def analyze_source(source, filename="<input>", max_nodes=MAX_NODES):
    """Return deterministic JSON-compatible findings using bounded local propagation."""
    tree = ast.parse(source, filename=filename)
    nodes = list(ast.walk(tree))
    truncated = len(nodes) > max_nodes
    if truncated:
        nodes = nodes[:max_nodes]
    patterns, compiled, tainted = {}, {}, set()
    # Ordered statements provide local, flow-insensitive assignment propagation.
    statements = [n for n in ast.walk(tree) if isinstance(n, (ast.Assign, ast.AnnAssign, ast.Call))]
    statements.sort(key=lambda n: (getattr(n, "lineno", 0), getattr(n, "col_offset", 0)))
    findings = []
    for node in statements[:max_nodes]:
        if isinstance(node, (ast.Assign, ast.AnnAssign)):
            value = node.value
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            value_name = _name(value)
            value_call = value if isinstance(value, ast.Call) else None
            literal = value.value if isinstance(value, ast.Constant) and isinstance(value.value, str) else None
            pat = patterns.get(value_name, literal)
            if value_call and _name(value_call.func) == "compile" and value_call.args:
                arg = value_call.args[0]
                pat = patterns.get(_name(arg), arg.value if isinstance(arg, ast.Constant) and isinstance(arg.value, str) else None)
            is_tainted = value_name in tainted or bool(value_call and (_name(value_call.func) in SOURCES or isinstance(value_call.func, ast.Attribute) and value_call.func.attr in SOURCES))
            if value_call and value_name in patterns:
                is_tainted = value_name in tainted
            for target in targets:
                if isinstance(target, ast.Name):
                    if pat is not None:
                        patterns[target.id] = pat
                    if value_call and _name(value_call.func) == "compile":
                        compiled[target.id] = pat
                    if is_tainted:
                        tainted.add(target.id)
                    else:
                        tainted.discard(target.id)
        elif isinstance(node, ast.Call):
            func = _name(node.func)
            if func in COMPILED and node.args:
                arg = node.args[0]
                pname = _name(arg)
                pat = patterns.get(pname, arg.value if isinstance(arg, ast.Constant) and isinstance(arg.value, str) else None)
                if isinstance(node.parent if hasattr(node, 'parent') else None, ast.Assign):
                    pass
            if func not in MATCHERS or not node.args:
                continue
            receiver = node.func.value if isinstance(node.func, ast.Attribute) else None
            is_compiled_method = isinstance(receiver, ast.Name) and receiver.id in compiled
            if is_compiled_method:
                pattern = compiled.get(_name(receiver))
                input_node = node.args[0]
            else:
                first = node.args[0]
                pattern = patterns.get(_name(first), first.value if isinstance(first, ast.Constant) and isinstance(first.value, str) else None)
                input_node = node.args[1] if len(node.args) > 1 else None
            input_name = _name(input_node)
            source = input_name in tainted or bool(isinstance(input_node, ast.Call) and (_name(input_node.func) in SOURCES or isinstance(input_node.func, ast.Attribute) and input_node.func.attr in SOURCES))
            risk = _risk(pattern)
            findings.append({"kind": "regex_call", "file": filename, "line": node.lineno, "column": node.col_offset,
                             "call": func, "pattern": pattern, "input": input_name or "expression",
                             "input_flow": "untrusted" if source else "unresolved", "risk": risk,
                             "assessment": "heuristic; does not establish exploitability"})
    findings.sort(key=lambda f: (f["file"], f["line"], f["column"], f["call"]))
    return {"schema_version": 1, "file": filename, "bounded": {"max_nodes": max_nodes, "visited_nodes": len(nodes), "truncated": truncated}, "findings": findings}
