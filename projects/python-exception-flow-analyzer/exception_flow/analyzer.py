from __future__ import annotations

import ast
import builtins
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Iterable


@dataclass(frozen=True)
class AnalysisConfig:
    max_files: int = 200
    max_nodes: int = 100_000
    max_call_depth: int = 12

    def __post_init__(self) -> None:
        if self.max_files < 0 or self.max_nodes < 0 or self.max_call_depth < 0:
            raise ValueError("analysis limits must be non-negative")


def _name(node: ast.AST | None) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = _name(node.value)
        return f"{base}.{node.attr}" if base else node.attr
    if isinstance(node, ast.Tuple):
        names = [_name(item) for item in node.elts]
        return "|".join(item for item in names if item) or None
    return None


def _leaf(name: str | None) -> str | None:
    return name.rsplit(".", 1)[-1] if name else None


@dataclass(frozen=True)
class ExceptionEvent:
    type: str
    line: int
    explicit: bool
    origin_function: str
    origin_line: int
    via: str | None = None
    call_line: int | None = None
    trace: tuple[str, ...] = ()

    def as_dict(self) -> dict[str, Any]:
        result: dict[str, Any] = {
            "type": self.type,
            "line": self.line,
            "explicit": self.explicit,
            "origin": {"function": self.origin_function, "line": self.origin_line},
            "trace": list(self.trace),
        }
        if self.via is not None:
            result["via"] = self.via
            result["caller"] = self.trace[0] if self.trace else None
        if self.call_line is not None:
            result["call_line"] = self.call_line
        return result


@dataclass(frozen=True)
class Outcome:
    kind: str
    event: ExceptionEvent | None = None


@dataclass
class FlowResult:
    outcomes: list[Outcome] = field(default_factory=lambda: [Outcome("normal")])
    uncertainties: list[dict[str, Any]] = field(default_factory=list)


@dataclass
class FunctionInfo:
    qualname: str
    path: str
    node: ast.FunctionDef | ast.AsyncFunctionDef
    lexical_parents: tuple[str, ...] = ()
    module_level: bool = False
    local_binding: bool = False


@dataclass
class Summary:
    raises: list[ExceptionEvent] = field(default_factory=list)
    uncertainties: list[dict[str, Any]] = field(default_factory=list)
    diagnostics: list[dict[str, Any]] = field(default_factory=list)


class Analyzer:
    """Analyze exception flow from source syntax without importing project code."""

    def __init__(self, config: AnalysisConfig | None = None):
        self.config = config or AnalysisConfig()
        self._functions: dict[str, FunctionInfo] = {}
        self._functions_by_leaf: dict[str, list[str]] = {}
        self._classes_by_path: dict[str, dict[str, tuple[str, ...] | None]] = {}
        self._classes: dict[str, tuple[str, ...] | None] = {}

    def analyze(self, paths: list[str | Path]) -> dict[str, Any]:
        files = sorted((Path(path) for path in paths), key=lambda path: path.as_posix())
        if len(files) > self.config.max_files:
            raise ValueError(f"file limit exceeded: {len(files)} > {self.config.max_files}")

        parsed: list[tuple[str, ast.Module]] = []
        total_nodes = 0
        for path in files:
            source = path.read_text(encoding="utf-8")
            try:
                tree = ast.parse(source, filename=str(path))
            except RecursionError as exc:
                raise ValueError(f"AST recursion limit exceeded while parsing {path}") from exc
            node_count = sum(1 for _ in ast.walk(tree))
            total_nodes += node_count
            if total_nodes > self.config.max_nodes:
                raise ValueError(f"AST node limit exceeded: {total_nodes} > {self.config.max_nodes}")
            parsed.append((path.as_posix(), tree))

        self._index(parsed)
        summaries = self._summarize_all()

        diagnostics: list[dict[str, Any]] = []
        flows: list[dict[str, Any]] = []
        for qualname in sorted(self._functions):
            info = self._functions[qualname]
            summary = summaries[qualname]
            flows.append({
                "function": qualname,
                "raises": [event.as_dict() for event in self._unique_events(summary.raises)],
                "uncertain": bool(summary.uncertainties),
                "uncertainties": self._unique_uncertainties(summary.uncertainties),
            })
            for event in summary.raises:
                if event.via is not None:
                    diagnostics.append({
                        "code": "exception_propagation",
                        "path": info.path,
                        "function": qualname,
                        "line": event.line,
                        "call_line": event.call_line,
                        "callee": event.via,
                        "exception": event.type,
                        "raise_line": event.origin_line,
                        "origin": {"function": event.origin_function, "line": event.origin_line},
                        "trace": list(event.trace),
                    })
            diagnostics.extend(self._uncertainty_diagnostics(summary.uncertainties, info))

            diagnostics.extend(summary.diagnostics)

        diagnostics.sort(key=lambda item: (
            str(item.get("path", "")), int(item.get("line", 0)), str(item.get("code", "")),
            str(item.get("exception", "")), str(item.get("handler", "")),
        ))
        return {
            "schema_version": 1,
            "limits": {
                "files": self.config.max_files,
                "nodes": self.config.max_nodes,
                "call_depth": self.config.max_call_depth,
            },
            "flows": flows,
            "diagnostics": self._dedupe_diagnostics(diagnostics),
        }

    def _index(self, parsed: list[tuple[str, ast.Module]]) -> None:
        self._functions = {}
        self._functions_by_leaf = {}
        self._classes_by_path = {}
        self._classes = {}

        for path, tree in parsed:
            local_classes: dict[str, tuple[str, ...] | None] = {}
            for node in ast.walk(tree):
                if isinstance(node, ast.ClassDef):
                    bases = tuple(_leaf(_name(base)) or "Unknown" for base in node.bases)
                    if not bases:
                        bases = ("object",)
                    if node.name not in local_classes:
                        local_classes[node.name] = bases
                    elif local_classes[node.name] != bases:
                        local_classes[node.name] = None
            self._classes_by_path[path] = local_classes
            for name, base in local_classes.items():
                if name not in self._classes:
                    self._classes[name] = base
                elif self._classes[name] != base:
                    self._classes[name] = None

            # Keep lexical ownership in function names while indexing nested definitions.
            pending: list[tuple[ast.AST, tuple[str, ...], tuple[str, ...], bool]] = [(tree, (), (), False)]
            while pending:
                node, owners, lexical_parents, in_function_body = pending.pop()
                children = list(ast.iter_child_nodes(node))
                for child in reversed(children):
                    if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)):
                        parts = owners + (child.name,)
                        qualname = f"{path}:{'.'.join(parts)}"
                        self._functions[qualname] = FunctionInfo(
                            qualname,
                            path,
                            child,
                            lexical_parents,
                            module_level=not owners and not lexical_parents,
                            local_binding=in_function_body,
                        )
                        pending.append((child, parts, lexical_parents + (qualname,), True))
                    elif isinstance(child, ast.ClassDef):
                        pending.append((child, owners + (child.name,), lexical_parents, False))
                    else:
                        pending.append((child, owners, lexical_parents, in_function_body))

        for qualname in sorted(self._functions):
            leaf = qualname.rsplit(":", 1)[-1].rsplit(".", 1)[-1]
            self._functions_by_leaf.setdefault(leaf, []).append(qualname)

    def _summarize_all(self) -> dict[str, Summary]:
        summaries = {qualname: Summary() for qualname in self._functions}
        # Monotone propagation reaches every acyclic call chain in at most depth + 1 rounds.
        # Events retain a shortest deterministic trace so recursion converges as well.
        for _ in range(self.config.max_call_depth + 1):
            updated = {
                qualname: self._evaluate_function(info, summaries)
                for qualname, info in sorted(self._functions.items())
            }
            if self._same_summaries(summaries, updated):
                summaries = updated
                break
            summaries = updated
        return summaries

    def _evaluate_function(self, info: FunctionInfo, summaries: dict[str, Summary]) -> Summary:
        try:
            result = self._block(info.node.body, info, summaries, None, 0)
        except RecursionError:
            return Summary([], [{
                "kind": "analysis_recursion_limit",
                "function": info.qualname,
                "line": getattr(info.node, "lineno", 1),
            }])
        events = [outcome.event for outcome in result.outcomes if outcome.kind == "raise" and outcome.event]
        handler_diagnostics = [item["diagnostic"] for item in result.uncertainties
                               if item.get("kind") == "handler_diagnostic"]
        uncertainties = [item for item in result.uncertainties if item.get("kind") != "handler_diagnostic"]
        return Summary(self._unique_events(events), self._unique_uncertainties(uncertainties),
                       self._dedupe_diagnostics(handler_diagnostics))

    def _block(
        self,
        statements: Iterable[ast.stmt],
        info: FunctionInfo,
        summaries: dict[str, Summary],
        active_exception: ExceptionEvent | None,
        structure_depth: int,
    ) -> FlowResult:
        if structure_depth > min(self.config.max_nodes, 400):
            return FlowResult(
                [Outcome("normal")],
                [{"kind": "analysis_recursion_limit", "function": info.qualname, "line": 1}],
            )
        current = FlowResult()
        for statement in statements:
            next_outcomes: list[Outcome] = []
            uncertainties = list(current.uncertainties)
            for outcome in current.outcomes:
                if outcome.kind != "normal":
                    next_outcomes.append(outcome)
                    continue
                result = self._statement(statement, info, summaries, active_exception, structure_depth + 1)
                next_outcomes.extend(result.outcomes)
                uncertainties.extend(result.uncertainties)
            current = FlowResult(self._unique_outcomes(next_outcomes), self._unique_uncertainties(uncertainties))
        return current

    def _statement(
        self,
        statement: ast.stmt,
        info: FunctionInfo,
        summaries: dict[str, Summary],
        active_exception: ExceptionEvent | None,
        structure_depth: int,
    ) -> FlowResult:
        if isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            return FlowResult()
        if isinstance(statement, ast.Return):
            expressions = self._expression_result(statement.value, info, summaries)
            outcomes = [Outcome("raise", event) for event in expressions.raises]
            outcomes.append(Outcome("return"))
            return FlowResult(self._unique_outcomes(outcomes), expressions.uncertainties)
        if isinstance(statement, ast.Raise):
            expressions = self._expression_result(statement.exc, info, summaries)
            outcomes = [Outcome("raise", event) for event in expressions.raises]
            if statement.exc is None:
                event = active_exception or self._event(info, "Unknown", statement.lineno, False)
            else:
                event = self._event(info, self._raised_type(statement.exc), statement.lineno, True)
            outcomes.append(Outcome("raise", event))
            return FlowResult(self._unique_outcomes(outcomes), expressions.uncertainties)
        if isinstance(statement, ast.If):
            test = self._expression_result(statement.test, info, summaries)
            then_result = self._block(statement.body, info, summaries, active_exception, structure_depth + 1)
            else_result = self._block(statement.orelse, info, summaries, active_exception, structure_depth + 1)
            outcomes = [Outcome("raise", event) for event in test.raises]
            outcomes.extend(then_result.outcomes)
            outcomes.extend(else_result.outcomes)
            return FlowResult(self._unique_outcomes(outcomes), self._combine_uncertainties(
                test.uncertainties, then_result.uncertainties, else_result.uncertainties))
        if isinstance(statement, (ast.Try, getattr(ast, "TryStar", ast.Try))):
            return self._try_statement(statement, info, summaries, active_exception, structure_depth)
        if isinstance(statement, (ast.For, ast.AsyncFor, ast.While)):
            test_node = statement.iter if isinstance(statement, (ast.For, ast.AsyncFor)) else statement.test
            test = self._expression_result(test_node, info, summaries)
            body = self._block(statement.body, info, summaries, active_exception, structure_depth + 1)
            else_result = self._block(statement.orelse, info, summaries, active_exception, structure_depth + 1)
            outcomes = [Outcome("raise", event) for event in test.raises]
            outcomes.append(Outcome("normal"))  # The loop may execute zero times.
            outcomes.extend(Outcome("normal") if item.kind in ("normal", "break", "continue") else item
                            for item in body.outcomes)
            outcomes.extend(else_result.outcomes)
            return FlowResult(self._unique_outcomes(outcomes), self._combine_uncertainties(
                test.uncertainties, body.uncertainties, else_result.uncertainties))
        if isinstance(statement, (ast.With, ast.AsyncWith)):
            expressions = [self._expression_result(item.context_expr, info, summaries)
                           for item in statement.items]
            body = self._block(statement.body, info, summaries, active_exception, structure_depth + 1)
            outcomes = [Outcome("raise", event) for result in expressions for event in result.raises]
            outcomes.extend(body.outcomes)
            uncertainties = [u for result in expressions for u in result.uncertainties]
            uncertainties.extend(body.uncertainties)
            uncertainties.extend({
                "kind": "dynamic_context_manager",
                "function": info.qualname,
                "line": item.context_expr.lineno,
            } for item in statement.items)
            return FlowResult(self._unique_outcomes(outcomes), self._unique_uncertainties(uncertainties))
        if isinstance(statement, ast.Assert):
            values = [self._expression_result(statement.test, info, summaries)]
            if statement.msg is not None:
                values.append(self._expression_result(statement.msg, info, summaries))
            outcomes = [Outcome("raise", event) for result in values for event in result.raises]
            outcomes.extend((Outcome("normal"), Outcome("raise", self._event(
                info, "AssertionError", statement.lineno, True))))
            return FlowResult(self._unique_outcomes(outcomes), self._combine_uncertainties(
                *(result.uncertainties for result in values)))
        if isinstance(statement, ast.Match):
            subject = self._expression_result(statement.subject, info, summaries)
            branches = [self._block(case.body, info, summaries, active_exception, structure_depth + 1)
                        for case in statement.cases]
            outcomes = [Outcome("raise", event) for event in subject.raises]
            outcomes.append(Outcome("normal"))  # No case is necessarily exhaustive.
            outcomes.extend(outcome for branch in branches for outcome in branch.outcomes)
            return FlowResult(self._unique_outcomes(outcomes), self._combine_uncertainties(
                subject.uncertainties, *(branch.uncertainties for branch in branches)))
        if isinstance(statement, ast.Break):
            return FlowResult([Outcome("break")])
        if isinstance(statement, ast.Continue):
            return FlowResult([Outcome("continue")])

        expressions = self._expression_result(statement, info, summaries)
        outcomes = [Outcome("raise", event) for event in expressions.raises]
        outcomes.append(Outcome("normal"))
        return FlowResult(self._unique_outcomes(outcomes), expressions.uncertainties)

    def _try_statement(
        self,
        statement: ast.Try,
        info: FunctionInfo,
        summaries: dict[str, Summary],
        active_exception: ExceptionEvent | None,
        structure_depth: int,
    ) -> FlowResult:
        body = self._block(statement.body, info, summaries, active_exception, structure_depth + 1)
        normal_body = [outcome for outcome in body.outcomes if outcome.kind == "normal"]
        returns = [outcome for outcome in body.outcomes if outcome.kind in ("return", "break", "continue")]
        remaining = [outcome.event for outcome in body.outcomes if outcome.kind == "raise" and outcome.event]
        outcomes: list[Outcome] = list(returns)
        uncertainties = list(body.uncertainties)

        # An else suite only runs for paths that complete the try body normally.
        if normal_body:
            else_result = self._block(statement.orelse, info, summaries, active_exception, structure_depth + 1)
            outcomes.extend(else_result.outcomes)
            uncertainties.extend(else_result.uncertainties)

        previous_handlers: list[list[str]] = []
        for handler in statement.handlers:
            caught = self._handler_types(handler.type)
            shadowed = any(self._handler_covers(prior, caught, info.path) for prior in previous_handlers)
            if shadowed:
                self._record_handler_diagnostic(uncertainties, {
                    "code": "unreachable_handler",
                    "path": info.path,
                    "function": info.qualname,
                    "line": handler.lineno,
                    "handler": self._handler_label(caught),
                    "message": "handler is covered by an earlier handler",
                })
                previous_handlers.append(caught)
                continue

            matched: list[ExceptionEvent] = []
            ambiguous: list[ExceptionEvent] = []
            still_pending: list[ExceptionEvent] = []
            for event in remaining:
                decision = self._event_matches(event.type, caught, info.path)
                if decision is True:
                    matched.append(event)
                elif decision is None:
                    ambiguous.append(event)
                    still_pending.append(event)
                else:
                    still_pending.append(event)
            remaining = still_pending

            can_run_uncertainly = any(item.get("kind") != "handler_diagnostic"
                                      for item in body.uncertainties)
            if not matched and not ambiguous and not can_run_uncertainly:
                self._record_handler_diagnostic(uncertainties, {
                    "code": "ineffective_handler",
                    "path": info.path,
                    "function": info.qualname,
                    "line": handler.lineno,
                    "handler": self._handler_label(caught),
                    "message": "handler has no statically matching raise in its try body",
                })
            for event in matched:
                self._record_handler_diagnostic(uncertainties, self._handler_match(
                    "handler_match", info, handler, caught, event))
            for event in ambiguous:
                self._record_handler_diagnostic(uncertainties, self._handler_match(
                    "possible_handler_match", info, handler, caught, event))
            if can_run_uncertainly and not matched and not ambiguous:
                self._record_handler_diagnostic(uncertainties, {
                    "code": "possible_handler_match",
                    "path": info.path,
                    "function": info.qualname,
                    "line": handler.lineno,
                    "handler": self._handler_label(caught),
                    "message": "dynamic call may raise an exception caught by this handler",
                })

            if matched or ambiguous or can_run_uncertainly:
                active = matched[0] if matched else (ambiguous[0] if ambiguous else
                    self._event(info, "Unknown", handler.lineno, False))
                handler_result = self._block(handler.body, info, summaries, active, structure_depth + 1)
                outcomes.extend(handler_result.outcomes)
                uncertainties.extend(handler_result.uncertainties)

            previous_handlers.append(caught)

        outcomes.extend(Outcome("raise", event) for event in remaining)
        if statement.finalbody:
            outcomes, final_uncertainties = self._apply_finally(
                statement.finalbody, outcomes, info, summaries, active_exception, structure_depth + 1)
            uncertainties.extend(final_uncertainties)
        return FlowResult(self._unique_outcomes(outcomes), self._unique_uncertainties(uncertainties))

    def _apply_finally(
        self,
        finalbody: list[ast.stmt],
        incoming: list[Outcome],
        info: FunctionInfo,
        summaries: dict[str, Summary],
        active_exception: ExceptionEvent | None,
        structure_depth: int,
    ) -> tuple[list[Outcome], list[dict[str, Any]]]:
        results: list[Outcome] = []
        uncertainties: list[dict[str, Any]] = []
        for prior in self._unique_outcomes(incoming):
            pending_exception = prior.event if prior.kind == "raise" else active_exception
            final = self._block(finalbody, info, summaries, pending_exception, structure_depth + 1)
            uncertainties.extend(final.uncertainties)
            for current in final.outcomes:
                if current.kind == "normal":
                    results.append(prior)
                else:
                    results.append(current)
        return self._unique_outcomes(results), self._unique_uncertainties(uncertainties)

    def _expression_result(self, node: ast.AST | None, info: FunctionInfo, summaries: dict[str, Summary]) -> "ExpressionResult":
        if node is None:
            return ExpressionResult()
        raises: list[ExceptionEvent] = []
        uncertainties: list[dict[str, Any]] = []
        pending = [node]
        while pending:
            current = pending.pop()
            if isinstance(current, (ast.Lambda, ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                continue
            if isinstance(current, ast.Call):
                callee_name = _name(current.func)
                target = self._resolve_call(callee_name, info)
                if target is not None:
                    nested = summaries.get(target, Summary())
                    if self.config.max_call_depth == 0:
                        uncertainties.append({
                            "kind": "call_depth_limit",
                            "function": info.qualname,
                            "line": current.lineno,
                            "callee": target,
                        })
                    for event in nested.raises:
                        if len(event.trace) - 1 >= self.config.max_call_depth:
                            uncertainties.append({
                                "kind": "call_depth_limit",
                                "function": info.qualname,
                                "line": current.lineno,
                                "callee": target,
                            })
                            continue
                        raises.append(ExceptionEvent(
                            type=event.type,
                            line=current.lineno,
                            explicit=event.explicit,
                            origin_function=event.origin_function,
                            origin_line=event.origin_line,
                            via=target,
                            call_line=current.lineno,
                            trace=(info.qualname, *event.trace),
                        ))
                    for uncertainty in nested.uncertainties:
                        origin = uncertainty.get("origin") or {
                            "function": uncertainty.get("function", target),
                            "line": uncertainty.get("line", current.lineno),
                            "kind": uncertainty.get("kind", "unknown"),
                        }
                        uncertainties.append({
                            "kind": "uncertain_callee",
                            "function": info.qualname,
                            "line": current.lineno,
                            "callee": target,
                            "origin": origin,
                        })
                elif self._known_constructor(callee_name, info.path):
                    pass
                else:
                    uncertainties.append({
                        "kind": "dynamic_call",
                        "function": info.qualname,
                        "line": current.lineno,
                        "callee": callee_name or "<dynamic>",
                    })
            pending.extend(reversed(list(ast.iter_child_nodes(current))))
        return ExpressionResult(self._unique_events(raises), self._unique_uncertainties(uncertainties))

    def _resolve_call(self, name: str | None, current: FunctionInfo) -> str | None:
        leaf = _leaf(name)
        if leaf is None:
            return None
        if name and "." in name:
            prefix = name.rsplit(".", 1)[0]
            if prefix in ("self", "cls"):
                owner = current.qualname.rsplit(":", 1)[-1].rsplit(".", 1)[0]
                if "." in current.qualname.rsplit(":", 1)[-1]:
                    candidate = f"{current.path}:{owner}.{leaf}"
                    return candidate if candidate in self._functions else None
            return None
        candidates = self._functions_by_leaf.get(leaf, [])
        lexical_scopes = (current.qualname, *reversed(current.lexical_parents))
        for scope in lexical_scopes:
            nested = [
                candidate for candidate in candidates
                if self._functions[candidate].path == current.path
                and self._functions[candidate].local_binding
                and self._functions[candidate].lexical_parents
                and self._functions[candidate].lexical_parents[-1] == scope
            ]
            if nested:
                return nested[0] if len(nested) == 1 else None

        module_functions = [candidate for candidate in candidates if self._functions[candidate].module_level]
        local_module_functions = [candidate for candidate in module_functions
                                  if self._functions[candidate].path == current.path]
        if local_module_functions:
            return local_module_functions[0] if len(local_module_functions) == 1 else None
        return module_functions[0] if len(module_functions) == 1 else None

    def _known_constructor(self, name: str | None, current_path: str) -> bool:
        leaf = _leaf(name)
        if leaf is None:
            return False
        if leaf in self._classes_by_path.get(current_path, {}):
            return self._is_subclass(leaf, "BaseException", current_path) is True
        value = getattr(builtins, leaf, None)
        return isinstance(value, type) and issubclass(value, BaseException)

    def _raised_type(self, node: ast.AST) -> str:
        target = node.func if isinstance(node, ast.Call) else node
        name = _name(target)
        return _leaf(name) or "Unknown"

    @staticmethod
    def _event(info: FunctionInfo, exception: str, line: int, explicit: bool) -> ExceptionEvent:
        return ExceptionEvent(exception, line, explicit, info.qualname, line, trace=(info.qualname,))

    def _handler_types(self, node: ast.expr | None) -> list[str]:
        if node is None:
            return ["BaseException"]
        if isinstance(node, ast.Tuple):
            return [_leaf(_name(element)) or "Unknown" for element in node.elts]
        return [_leaf(_name(node)) or "Unknown"]

    @staticmethod
    def _handler_label(caught: list[str]) -> str:
        return "|".join(caught) if caught else "Unknown"

    def _event_matches(self, exception: str, caught: list[str], path: str) -> bool | None:
        decisions = [self._is_subclass(exception, handler, path) for handler in caught]
        if True in decisions:
            return True
        if None in decisions:
            return None
        return False

    def _is_subclass(self, child: str, parent: str, path: str) -> bool | None:
        local_classes = self._classes_by_path.get(path, {})

        def visit(current: str, seen: frozenset[str]) -> bool | None:
            if current == parent:
                return True
            if current in seen:
                return None

            current_type = getattr(builtins, current, None)
            parent_type = getattr(builtins, parent, None)
            if isinstance(current_type, type) and isinstance(parent_type, type):
                try:
                    return issubclass(current_type, parent_type)
                except TypeError:
                    return None

            if current in local_classes:
                bases = local_classes[current]
            else:
                bases = self._classes.get(current)
            if bases is None:
                return None

            decisions = [visit(base, seen | {current}) for base in bases]
            if True in decisions:
                return True
            if None in decisions:
                return None
            return False

        return visit(child, frozenset())

    def _handler_covers(self, prior: list[str], current: list[str], path: str) -> bool:
        return bool(current) and all(
            any(self._is_subclass(current_type, prior_type, path) is True for prior_type in prior)
            for current_type in current
        )

    def _handler_match(
        self,
        code: str,
        info: FunctionInfo,
        handler: ast.ExceptHandler,
        caught: list[str],
        event: ExceptionEvent,
    ) -> dict[str, Any]:
        return {
            "code": code,
            "path": info.path,
            "function": info.qualname,
            "line": handler.lineno,
            "raise_line": event.line,
            "exception": event.type,
            "handler": self._handler_label(caught),
            "origin": {"function": event.origin_function, "line": event.origin_line},
            "trace": list(event.trace),
        }

    @staticmethod
    def _record_handler_diagnostic(target: list[dict[str, Any]], diagnostic: dict[str, Any]) -> None:
        target.append({"kind": "handler_diagnostic", "diagnostic": diagnostic})

    def _uncertainty_diagnostics(self, uncertainties: list[dict[str, Any]], info: FunctionInfo) -> list[dict[str, Any]]:
        diagnostics = []
        for item in uncertainties:
            kind = item.get("kind")
            if kind == "dynamic_call":
                diagnostics.append({
                    "code": "dynamic_call",
                    "path": info.path,
                    "function": info.qualname,
                    "line": item.get("line", 0),
                    "callee": item.get("callee", "<dynamic>"),
                    "message": "call target is not statically resolved",
                })
            elif kind == "uncertain_callee":
                diagnostics.append({
                    "code": "uncertain_propagation",
                    "path": info.path,
                    "function": info.qualname,
                    "line": item.get("line", 0),
                    "callee": item.get("callee", "<unknown>"),
                    "origin": item.get("origin"),
                    "message": "callee contains unresolved exception behavior",
                })
            elif kind in ("call_depth_limit", "analysis_recursion_limit"):
                diagnostics.append({
                    "code": "analysis_limit",
                    "path": info.path,
                    "function": info.qualname,
                    "line": item.get("line", 0),
                    "limit": kind,
                    "message": "analysis stopped at a configured recursion bound",
                })
            elif kind == "dynamic_context_manager":
                diagnostics.append({
                    "code": "dynamic_context_manager",
                    "path": info.path,
                    "function": info.qualname,
                    "line": item.get("line", 0),
                    "message": "context manager entry and exit behavior is not statically resolved",
                })
        return diagnostics

    def _dedupe_diagnostics(self, diagnostics: Iterable[dict[str, Any]]) -> list[dict[str, Any]]:
        by_key: dict[str, dict[str, Any]] = {}
        for item in diagnostics:
            if item.get("kind") == "handler_diagnostic":
                item = item["diagnostic"]
            key = repr(self._freeze(item))
            by_key[key] = item
        return sorted(by_key.values(), key=lambda item: (
            str(item.get("path", "")), int(item.get("line", 0)), str(item.get("code", "")),
            str(item.get("exception", "")), str(item.get("handler", "")),
        ))

    @staticmethod
    def _freeze(value: Any) -> Any:
        if isinstance(value, dict):
            return tuple(sorted((key, Analyzer._freeze(item)) for key, item in value.items()))
        if isinstance(value, (list, tuple)):
            return tuple(Analyzer._freeze(item) for item in value)
        return value

    @staticmethod
    def _unique_events(events: Iterable[ExceptionEvent]) -> list[ExceptionEvent]:
        selected: dict[tuple[Any, ...], ExceptionEvent] = {}
        for event in events:
            key = (event.type, event.line, event.explicit, event.origin_function, event.origin_line,
                   event.via, event.call_line)
            prior = selected.get(key)
            if prior is None or (len(event.trace), event.trace) < (len(prior.trace), prior.trace):
                selected[key] = event
        return sorted(selected.values(), key=lambda event: (
            event.line, event.type, event.origin_function, event.origin_line, event.via or "", event.trace,
        ))

    @staticmethod
    def _unique_outcomes(outcomes: Iterable[Outcome]) -> list[Outcome]:
        unique: dict[tuple[Any, ...], Outcome] = {}
        for outcome in outcomes:
            event = outcome.event
            key = (outcome.kind, event.type, event.line, event.explicit, event.origin_function,
                   event.origin_line, event.via, event.call_line, event.trace) if event else (outcome.kind,)
            unique[key] = outcome
        return list(unique.values())

    @staticmethod
    def _unique_uncertainties(uncertainties: Iterable[dict[str, Any]]) -> list[dict[str, Any]]:
        unique: dict[str, dict[str, Any]] = {}
        for uncertainty in uncertainties:
            key = repr(Analyzer._freeze(uncertainty))
            unique[key] = uncertainty
        return sorted(unique.values(), key=lambda item: (
            str(item.get("function", "")), int(item.get("line", 0)), str(item.get("kind", "")),
            str(item.get("callee", "")),
        ))

    @staticmethod
    def _combine_uncertainties(*groups: Iterable[dict[str, Any]]) -> list[dict[str, Any]]:
        return Analyzer._unique_uncertainties(item for group in groups for item in group)

    @staticmethod
    def _same_summaries(left: dict[str, Summary], right: dict[str, Summary]) -> bool:
        def signature(summary: Summary) -> tuple[Any, ...]:
            events = tuple((event.type, event.line, event.explicit, event.origin_function, event.origin_line,
                            event.via, event.call_line, event.trace) for event in summary.raises)
            uncertainties = tuple(repr(Analyzer._freeze(item))
                                  for item in summary.uncertainties)
            return events, uncertainties
        return all(signature(left[key]) == signature(right[key]) for key in left)


@dataclass
class ExpressionResult:
    raises: list[ExceptionEvent] = field(default_factory=list)
    uncertainties: list[dict[str, Any]] = field(default_factory=list)
