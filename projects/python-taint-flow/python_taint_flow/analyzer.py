"""Bounded AST-only taint analysis with explainable flow paths."""
from __future__ import annotations

import ast
import json
from pathlib import Path
from typing import Any

DEFAULT_POLICY = Path(__file__).with_name("policy.json")
MAX_SOURCE_BYTES = 1_000_000
SEVERITIES = {"critical", "high", "medium", "low"}


def validate_policy(data: Any) -> dict[str, Any]:
    if not isinstance(data, dict) or data.get("version") != 1:
        raise ValueError("policy must be a JSON object with version 1")
    for key in ("sources", "sanitizers", "sinks"):
        values = data.get(key)
        if not isinstance(values, list) or not all(isinstance(item, str) and item for item in values):
            raise ValueError(f"policy field {key!r} must be a list of non-empty strings")
    if "severity" in data and data["severity"] not in SEVERITIES:
        raise ValueError("policy severity must be critical, high, medium, or low")
    return data


def load_policy(path: str | Path | None = None) -> dict[str, Any]:
    policy_path = Path(path) if path else DEFAULT_POLICY
    try:
        data = json.loads(policy_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as exc:
        raise ValueError(f"cannot read policy: {exc}") from exc
    return validate_policy(data)


def dotted(node: ast.AST) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = dotted(node.value)
        return f"{prefix}.{node.attr}" if prefix else node.attr
    return ""


def location(filename: str, node: ast.AST) -> dict[str, Any]:
    return {
        "file": filename,
        "line": getattr(node, "lineno", 1),
        "column": getattr(node, "col_offset", 0) + 1,
    }


class Engine:
    """Interpret a deliberately small subset of Python's AST with a shared budget."""

    def __init__(
        self,
        tree: ast.Module,
        filename: str,
        policy: dict[str, Any],
        max_depth: int,
        max_steps: int,
    ) -> None:
        self.tree = tree
        self.filename = filename
        self.policy = policy
        self.max_depth = max_depth
        self.remaining_steps = max_steps
        self.budget_reported = False
        self.functions: dict[str, ast.FunctionDef | ast.AsyncFunctionDef] = {
            stmt.name: stmt
            for stmt in tree.body
            if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef))
        }
        self.findings: list[dict[str, Any]] = []
        self._finding_keys: set[str] = set()
        self.diagnostics: list[dict[str, Any]] = []
        self._diagnostic_keys: set[str] = set()
        self.stack: list[str] = []
        self.module_env: dict[str, list[dict[str, Any]]] = {}

    def diagnostic(self, kind: str, node: ast.AST, message: str, **extra: Any) -> None:
        item = {
            "kind": kind,
            "file": self.filename,
            "line": getattr(node, "lineno", 1),
            "message": message,
            **extra,
        }
        key = json.dumps(item, sort_keys=True)
        if key not in self._diagnostic_keys:
            self._diagnostic_keys.add(key)
            self.diagnostics.append(item)

    def tick(self, node: ast.AST) -> bool:
        self.remaining_steps -= 1
        if self.remaining_steps >= 0:
            return True
        if not self.budget_reported:
            self.budget_reported = True
            self.diagnostic(
                "analysis_budget",
                node,
                "AST node budget exhausted; remaining flow was not analyzed",
            )
        return False

    @staticmethod
    def merge(*values: list[dict[str, Any]] | None) -> list[dict[str, Any]]:
        merged: list[dict[str, Any]] = []
        seen: set[str] = set()
        for value in values:
            for flow in value or []:
                key = json.dumps(flow, sort_keys=True)
                if key not in seen:
                    seen.add(key)
                    merged.append(flow)
        return merged

    def source_flow(self, name: str, node: ast.AST) -> list[dict[str, Any]]:
        source_location = location(self.filename, node)
        source_step = {
            "kind": "source",
            "line": source_location["line"],
            "column": source_location["column"],
        }
        source_step["call" if isinstance(node, ast.Call) else "expression"] = name
        return [
            {
                "source": name,
                "source_location": source_location,
                "path": [source_step],
            }
        ]

    def add_finding(self, sink: str, node: ast.Call, flow: dict[str, Any]) -> None:
        sink_location = location(self.filename, node)
        finding = {
            "source": flow["source"],
            "source_location": flow["source_location"],
            "sink": sink,
            "sink_location": sink_location,
            "path": flow["path"]
            + [
                {
                    "kind": "sink",
                    "call": sink,
                    "line": sink_location["line"],
                    "column": sink_location["column"],
                }
            ],
            "confidence": "high",
            "severity": self.policy.get("severity", "high"),
            "diagnostics": [],
        }
        key = json.dumps(finding, sort_keys=True)
        if key not in self._finding_keys:
            self._finding_keys.add(key)
            self.findings.append(finding)

    def expr(
        self,
        node: ast.AST | None,
        env: dict[str, list[dict[str, Any]]],
        depth: int,
    ) -> list[dict[str, Any]] | None:
        if node is None or self.budget_reported or not self.tick(node):
            return None
        if isinstance(node, ast.Name):
            return env.get(node.id)
        if isinstance(node, ast.Attribute):
            name = dotted(node)
            if name in self.policy["sources"]:
                return self.source_flow(name, node)
            return self.expr(node.value, env, depth)
        if isinstance(node, ast.Call):
            name = dotted(node.func)
            arg_flows = [self.expr(arg, env, depth) for arg in node.args]
            keyword_flows = [self.expr(kw.value, env, depth) for kw in node.keywords]
            if name in self.policy["sources"]:
                return self.source_flow(name, node)
            if name in self.policy["sanitizers"]:
                return None
            if name in self.policy["sinks"]:
                for flow in self.merge(*arg_flows, *keyword_flows):
                    self.add_finding(name, node, flow)
                return None
            function = self.functions.get(name)
            if function is not None:
                if isinstance(function, ast.AsyncFunctionDef):
                    self.diagnostic(
                        "unsupported",
                        node,
                        "async function calls are conservatively treated as argument-preserving",
                        feature="AsyncFunctionDef",
                    )
                    return self.merge(*arg_flows, *keyword_flows) or None
                return self.call_function(
                    name, function, node, arg_flows, keyword_flows, depth
                )
            # Unknown calls conservatively preserve tainted positional and keyword values.
            return self.merge(*arg_flows, *keyword_flows) or None
        if isinstance(node, ast.NamedExpr):
            value = self.expr(node.value, env, depth)
            self.assign(node.target, value, env, depth)
            return value
        if isinstance(node, ast.IfExp):
            test = self.expr(node.test, env, depth)
            if test:
                self.diagnostic(
                    "unsupported",
                    node.test,
                    "taint-dependent expression control flow is not modeled",
                    feature="IfExp",
                )
            return self.merge(self.expr(node.body, env, depth), self.expr(node.orelse, env, depth))
        if isinstance(node, ast.Constant):
            return None
        if isinstance(node, ast.Lambda):
            self.diagnostic(
                "unsupported",
                node,
                "lambda bodies and captured values are not expanded",
                feature="Lambda",
            )
            return None
        children = [self.expr(child, env, depth) for child in ast.iter_child_nodes(node)]
        flows = self.merge(*children)
        if flows and isinstance(
            node,
            (ast.Subscript, ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp, ast.Await, ast.Yield, ast.YieldFrom),
        ):
            self.diagnostic(
                "unsupported",
                node,
                "flow through this expression is approximated from its child expressions",
                feature=type(node).__name__,
            )
        return flows or None

    def call_function(
        self,
        name: str,
        function: ast.FunctionDef | ast.AsyncFunctionDef,
        call: ast.Call,
        arg_flows: list[list[dict[str, Any]] | None],
        keyword_flows: list[list[dict[str, Any]] | None],
        depth: int,
    ) -> list[dict[str, Any]] | None:
        if name in self.stack or depth >= self.max_depth:
            self.diagnostic(
                "recursion_limit",
                call,
                "function expansion stopped at recursion/depth bound",
                function=name,
            )
            return self.merge(*arg_flows, *keyword_flows) or None

        params = [*function.args.posonlyargs, *function.args.args]
        kwonly = function.args.kwonlyargs
        if function.args.vararg or function.args.kwarg:
            self.diagnostic(
                "unsupported",
                function,
                "variadic parameters are not bound precisely",
                feature="variadic_parameters",
            )

        bound: dict[str, list[dict[str, Any]] | None] = {}
        for index, argument in enumerate(call.args):
            if isinstance(argument, ast.Starred):
                self.diagnostic(
                    "unsupported",
                    argument,
                    "starred call arguments are conservatively bound to function parameters",
                    feature="Starred",
                )
                starred_flows = arg_flows[index]
                for param in params:
                    bound[param.arg] = self.merge(bound.get(param.arg), starred_flows) or None
                continue
            if index < len(params):
                bound[params[index].arg] = self.merge(
                    bound.get(params[index].arg), arg_flows[index]
                ) or None
        for index, keyword in enumerate(call.keywords):
            if keyword.arg is None:
                self.diagnostic(
                    "unsupported",
                    keyword,
                    "expanded keyword arguments are conservatively bound to function parameters",
                    feature="keyword_expansion",
                )
                for param in [*params, *kwonly]:
                    bound[param.arg] = self.merge(bound.get(param.arg), keyword_flows[index]) or None
            elif keyword.arg in {param.arg for param in [*params, *kwonly]}:
                bound[keyword.arg] = self.merge(bound.get(keyword.arg), keyword_flows[index]) or None

        default_start = len(params) - len(function.args.defaults)
        for index, default in enumerate(function.args.defaults):
            param = params[default_start + index]
            if param.arg not in bound:
                bound[param.arg] = self.expr(default, self.module_env, depth)
        for index, default in enumerate(function.args.kw_defaults):
            param = kwonly[index]
            if param.arg not in bound and default is not None:
                bound[param.arg] = self.expr(default, self.module_env, depth)

        local = dict(self.module_env)
        for param in [*params, *kwonly]:
            flows = bound.get(param.arg)
            local[param.arg] = [
                {
                    **flow,
                    "path": flow["path"]
                    + [
                        {
                            "kind": "parameter",
                            "function": name,
                            "name": param.arg,
                            "line": call.lineno,
                            "column": call.col_offset + 1,
                        }
                    ],
                }
                for flow in flows or []
            ]
        if function.args.vararg is not None:
            local[function.args.vararg.arg] = self.merge(*arg_flows) or []
        if function.args.kwarg is not None:
            local[function.args.kwarg.arg] = self.merge(*keyword_flows) or []
        self.stack.append(name)
        returned = self.block(function.body, local, depth + 1)
        self.stack.pop()
        return returned

    def assign(
        self,
        target: ast.AST,
        value: list[dict[str, Any]] | None,
        env: dict[str, list[dict[str, Any]]],
        depth: int,
    ) -> None:
        if isinstance(target, ast.Name):
            env[target.id] = [
                {
                    **flow,
                    "path": flow["path"]
                    + [
                        {
                            "kind": "assignment",
                            "name": target.id,
                            "line": target.lineno,
                            "column": target.col_offset + 1,
                        }
                    ],
                }
                for flow in value or []
            ]
        elif isinstance(target, (ast.Tuple, ast.List)):
            # Exact unpacking is not modeled; sharing taint across names is conservative.
            for item in target.elts:
                self.assign(item, value, env, depth)
        else:
            context_flows = self.target_context(target, env, depth)
            if self.merge(value, context_flows):
                self.diagnostic(
                    "unsupported",
                    target,
                    "tainted assignment target is not tracked in object or subscript state",
                    feature=type(target).__name__,
                )

    def target_context(
        self,
        target: ast.AST,
        env: dict[str, list[dict[str, Any]]],
        depth: int,
    ) -> list[dict[str, Any]] | None:
        if isinstance(target, ast.Attribute):
            return self.expr(target.value, env, depth)
        if isinstance(target, ast.Subscript):
            return self.merge(
                self.expr(target.value, env, depth),
                self.expr(target.slice, env, depth),
            ) or None
        if isinstance(target, (ast.Tuple, ast.List)):
            return self.merge(*(self.target_context(item, env, depth) for item in target.elts)) or None
        return None

    def join_envs(
        self,
        target: dict[str, list[dict[str, Any]]],
        *branches: dict[str, list[dict[str, Any]]],
    ) -> None:
        for key in set().union(*(branch.keys() for branch in branches)):
            values = [branch.get(key) for branch in branches]
            target[key] = self.merge(*values) or []

    def block(
        self,
        statements: list[ast.stmt],
        env: dict[str, list[dict[str, Any]]],
        depth: int,
    ) -> list[dict[str, Any]] | None:
        returned: list[dict[str, Any]] | None = None
        for stmt in statements:
            if not self.tick(stmt):
                break
            if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                if not any(registered is stmt for registered in self.functions.values()):
                    self.diagnostic(
                        "unsupported",
                        stmt,
                        "conditional or nested function definitions are not registered for expansion",
                        feature=type(stmt).__name__,
                    )
            elif isinstance(stmt, ast.ClassDef):
                self.diagnostic(
                    "unsupported",
                    stmt,
                    "class bodies and methods are not expanded",
                    feature="ClassDef",
                )
            elif isinstance(stmt, ast.Assign):
                value = self.expr(stmt.value, env, depth)
                for target in stmt.targets:
                    self.assign(target, value, env, depth)
            elif isinstance(stmt, ast.AnnAssign):
                if stmt.value is not None:
                    self.assign(stmt.target, self.expr(stmt.value, env, depth), env, depth)
            elif isinstance(stmt, ast.AugAssign):
                current = (
                    env.get(stmt.target.id)
                    if isinstance(stmt.target, ast.Name)
                    else self.target_context(stmt.target, env, depth)
                )
                value = self.merge(current, self.expr(stmt.value, env, depth)) or None
                self.assign(stmt.target, value, env, depth)
            elif isinstance(stmt, ast.Expr):
                self.expr(stmt.value, env, depth)
            elif isinstance(stmt, ast.Return):
                value = self.expr(stmt.value, env, depth)
                returned = self.merge(returned, self.return_flows(value, stmt)) or None
                break
            elif isinstance(stmt, ast.If):
                test_flows = self.expr(stmt.test, env, depth)
                if test_flows:
                    self.diagnostic(
                        "unsupported",
                        stmt.test,
                        "taint-dependent branch control is not propagated to branch values",
                        feature="If",
                    )
                left, right = dict(env), dict(env)
                left_return = self.block(stmt.body, left, depth)
                right_return = self.block(stmt.orelse, right, depth)
                self.join_envs(env, left, right)
                returned = self.merge(returned, left_return, right_return) or None
            elif isinstance(stmt, (ast.For, ast.AsyncFor)):
                iterable = self.expr(stmt.iter, env, depth)
                self.diagnostic(
                    "unsupported",
                    stmt,
                    "loop body is analyzed once; iterable taint is assigned to the loop target",
                    feature=type(stmt).__name__,
                )
                self.assign(stmt.target, iterable, env, depth)
                before, body_env = dict(env), dict(env)
                self.block(stmt.body, body_env, depth)
                self.join_envs(env, before, body_env)
                self.block(stmt.orelse, env, depth)
            elif isinstance(stmt, ast.While):
                test_flows = self.expr(stmt.test, env, depth)
                self.diagnostic(
                    "unsupported",
                    stmt,
                    "while body is analyzed once and loop control dependence is not modeled",
                    feature="While",
                )
                if test_flows:
                    self.diagnostic(
                        "unsupported",
                        stmt.test,
                        "tainted loop condition is not propagated to loop body values",
                        feature="WhileTest",
                    )
                before, body_env = dict(env), dict(env)
                self.block(stmt.body, body_env, depth)
                self.join_envs(env, before, body_env)
                self.block(stmt.orelse, env, depth)
            elif isinstance(stmt, (ast.Try, ast.With, ast.AsyncWith)):
                self.diagnostic(
                    "unsupported",
                    stmt,
                    "nested control flow is analyzed conservatively",
                    feature=type(stmt).__name__,
                )
                if isinstance(stmt, (ast.With, ast.AsyncWith)):
                    for item in stmt.items:
                        flows = self.expr(item.context_expr, env, depth)
                        if item.optional_vars is not None:
                            self.assign(item.optional_vars, flows, env, depth)
                body_env = dict(env)
                branches = [body_env]
                self.block(stmt.body, body_env, depth)
                for handler in getattr(stmt, "handlers", []):
                    handler_env = dict(env)
                    if handler.type is not None:
                        self.expr(handler.type, handler_env, depth)
                    self.block(handler.body, handler_env, depth)
                    branches.append(handler_env)
                self.join_envs(env, *branches)
                self.block(getattr(stmt, "orelse", []), env, depth)
                self.block(getattr(stmt, "finalbody", []), env, depth)
            elif isinstance(stmt, ast.Delete):
                for target in stmt.targets:
                    if isinstance(target, ast.Name):
                        env.pop(target.id, None)
                    else:
                        self.diagnostic(
                            "unsupported",
                            target,
                            "delete of object or subscript state is not tracked",
                            feature=type(target).__name__,
                        )
            elif isinstance(stmt, ast.Match):
                subject = self.expr(stmt.subject, env, depth)
                self.diagnostic(
                    "unsupported",
                    stmt,
                    "match cases are analyzed as independent branches",
                    feature="Match",
                )
                branches = []
                for case in stmt.cases:
                    case_env = dict(env)
                    if case.guard is not None:
                        guard = self.expr(case.guard, case_env, depth)
                        if guard:
                            self.diagnostic(
                                "unsupported",
                                case.guard,
                                "taint-dependent match guard is not modeled",
                                feature="MatchGuard",
                            )
                    if case.pattern and isinstance(case.pattern, ast.MatchAs) and case.pattern.name:
                        self.assign(
                            ast.Name(id=case.pattern.name, ctx=ast.Store()), subject, case_env, depth
                        )
                    self.block(case.body, case_env, depth)
                    branches.append(case_env)
                self.join_envs(env, dict(env), *branches)
            elif isinstance(stmt, (ast.Raise, ast.Assert)):
                self.expr(getattr(stmt, "exc", None), env, depth)
                self.expr(getattr(stmt, "cause", None), env, depth)
                self.expr(getattr(stmt, "test", None), env, depth)
                self.expr(getattr(stmt, "msg", None), env, depth)
            elif isinstance(stmt, (ast.Global, ast.Nonlocal)):
                self.diagnostic(
                    "unsupported",
                    stmt,
                    "global and nonlocal assignments are not reflected in enclosing scopes",
                    feature=type(stmt).__name__,
                )
            elif isinstance(stmt, (ast.Break, ast.Continue, ast.Pass, ast.Import, ast.ImportFrom)):
                continue
            else:
                flows = self.merge(
                    *(self.expr(child, env, depth) for child in ast.iter_child_nodes(stmt))
                )
                if flows:
                    self.diagnostic(
                        "unsupported",
                        stmt,
                        "tainted flow through this statement is not modeled precisely",
                        feature=type(stmt).__name__,
                    )
        return returned

    def return_flows(
        self, flows: list[dict[str, Any]] | None, stmt: ast.Return
    ) -> list[dict[str, Any]] | None:
        if not flows:
            return None
        return [
            {
                **flow,
                "path": flow["path"]
                + [
                    {
                        "kind": "return",
                        "function": self.stack[-1] if self.stack else "<module>",
                        "line": stmt.lineno,
                        "column": stmt.col_offset + 1,
                    }
                ],
            }
            for flow in flows
        ]

    def run(self) -> dict[str, Any]:
        self.module_env = {}
        self.block(self.tree.body, self.module_env, 0)
        if self.diagnostics:
            # Any approximation in the analyzed file lowers the confidence of its findings.
            for finding in self.findings:
                finding["confidence"] = "medium"
                finding["diagnostics"] = list(self.diagnostics)
        self.findings.sort(
            key=lambda finding: (
                finding["sink_location"]["file"],
                finding["sink_location"]["line"],
                finding["sink_location"]["column"],
                finding["source_location"]["file"],
                finding["source_location"]["line"],
                finding["source_location"]["column"],
                finding["source"],
                json.dumps(finding["path"], sort_keys=True),
            )
        )
        self.diagnostics.sort(
            key=lambda diagnostic: (
                diagnostic["file"],
                diagnostic.get("line", 1),
                diagnostic["kind"],
                diagnostic.get("feature", ""),
                diagnostic["message"],
            )
        )
        return {"findings": self.findings, "diagnostics": self.diagnostics, "parse_error": None}


def analyze_source(
    source: str,
    filename: str = "<memory>",
    policy: dict[str, Any] | None = None,
    max_depth: int = 12,
    max_steps: int = 10000,
) -> dict[str, Any]:
    if len(source.encode("utf-8", errors="replace")) > MAX_SOURCE_BYTES:
        return {
            "findings": [],
            "diagnostics": [
                {"kind": "input_limit", "file": filename, "message": "source exceeds one megabyte"}
            ],
            "parse_error": None,
        }
    try:
        tree = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return {
            "findings": [],
            "diagnostics": [],
            "parse_error": {
                "file": filename,
                "line": exc.lineno,
                "column": exc.offset,
                "message": exc.msg,
            },
        }
    active_policy = load_policy() if policy is None else validate_policy(policy)
    return Engine(tree, filename, active_policy, max_depth, max_steps).run()


def analyze_path(
    path: str | Path,
    policy_path: str | Path | None = None,
    max_depth: int = 12,
    max_steps: int = 10000,
) -> dict[str, Any]:
    root = Path(path)
    policy = load_policy(policy_path)
    if root.is_file():
        paths = [root]
    elif root.is_dir():
        paths = sorted(root.rglob("*.py"))
    else:
        return {
            "files_scanned": 0,
            "findings": [],
            "diagnostics": [
                {"kind": "read_error", "file": root.as_posix(), "message": "path is not a file or directory"}
            ],
            "parse_errors": [],
        }
    results = []
    for file in paths:
        try:
            if file.stat().st_size > MAX_SOURCE_BYTES:
                results.append(
                    {
                        "findings": [],
                        "diagnostics": [
                            {
                                "kind": "input_limit",
                                "file": file.as_posix(),
                                "message": "source exceeds one megabyte",
                            }
                        ],
                        "parse_error": None,
                    }
                )
                continue
            results.append(
                analyze_source(
                    file.read_text(encoding="utf-8"),
                    file.as_posix(),
                    policy,
                    max_depth,
                    max_steps,
                )
            )
        except (OSError, UnicodeError) as exc:
            results.append(
                {
                    "findings": [],
                    "diagnostics": [
                        {"kind": "read_error", "file": file.as_posix(), "message": str(exc)}
                    ],
                    "parse_error": None,
                }
            )
    return {
        "files_scanned": len(paths),
        "findings": [finding for result in results for finding in result["findings"]],
        "diagnostics": [diagnostic for result in results for diagnostic in result["diagnostics"]],
        "parse_errors": [result["parse_error"] for result in results if result["parse_error"]],
    }
