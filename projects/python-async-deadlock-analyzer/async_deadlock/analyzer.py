"""AST extraction and bounded wait-for cycle analysis for asyncio programs."""

from __future__ import annotations

import ast
from dataclasses import dataclass, field
from collections.abc import Iterable
from pathlib import Path


@dataclass(frozen=True, order=True)
class Location:
    file: str
    line: int
    column: int

    def json(self) -> dict[str, object]:
        return {"file": self.file, "line": self.line, "column": self.column}


@dataclass(frozen=True)
class AnalysisLimits:
    max_tasks: int = 128
    max_edges: int = 512
    max_cycle_length: int = 16
    max_paths: int = 128
    max_cycles: int = 128
    max_search_states: int = 50_000

    def __post_init__(self) -> None:
        for name, value in vars(self).items():
            if value < 1:
                raise ValueError(f"{name} must be at least 1")


@dataclass(frozen=True)
class Edge:
    source: str
    target: str
    kind: str
    location: Location
    conditional: bool = False

    def json(self) -> dict[str, object]:
        return {
            "from": self.source,
            "to": self.target,
            "kind": self.kind,
            "location": self.location.json(),
            "conditional": self.conditional,
        }


@dataclass(frozen=True)
class TaskSpec:
    identifier: str
    name: str
    scope: str
    function: str
    call: ast.Call
    location: Location
    conditional: bool
    is_root: bool = False


@dataclass(frozen=True)
class HeldLock:
    location: Location
    conditional: bool


@dataclass
class FlowState:
    held: dict[str, HeldLock] = field(default_factory=dict)
    conditional: bool = False
    active: bool = True

    def copy(self, *, conditional: bool | None = None) -> FlowState:
        return FlowState(
            dict(self.held),
            self.conditional if conditional is None else conditional,
            self.active,
        )

    def key(self) -> tuple[tuple[tuple[str, Location, bool], ...], bool, bool]:
        held = tuple(
            sorted((name, item.location, item.conditional) for name, item in self.held.items())
        )
        return held, self.conditional, self.active


class _Indexer(ast.NodeVisitor):
    """Collect coroutine definitions, task instances, and lock aliases."""

    def __init__(self, file: str):
        self.file = file
        self.functions: dict[str, ast.AsyncFunctionDef] = {}
        self.tasks: list[TaskSpec] = []
        self.task_bindings: dict[tuple[str, str], str] = {}
        self.lock_bindings: dict[tuple[str, str], str] = {}
        self.diagnostics: list[dict[str, object]] = []
        self.scope = ""
        self.scope_stack: list[str] = []
        self.conditional = False
        self.claimed_task_calls: set[int] = set()

    @staticmethod
    def dotted(node: ast.AST) -> str:
        if isinstance(node, ast.Name):
            return node.id
        if isinstance(node, ast.Attribute):
            prefix = _Indexer.dotted(node.value)
            return f"{prefix}.{node.attr}" if prefix else node.attr
        return ""

    def location(self, node: ast.AST) -> Location:
        return Location(self.file, getattr(node, "lineno", 1), getattr(node, "col_offset", 0) + 1)

    def diagnostic(self, node: ast.AST, code: str, message: str) -> None:
        diagnostic = {
            "code": code,
            "message": message,
            "location": self.location(node).json(),
        }
        if diagnostic not in self.diagnostics:
            self.diagnostics.append(diagnostic)

    @staticmethod
    def _is_task_factory(name: str) -> bool:
        return name in {"asyncio.create_task", "asyncio.tasks.create_task", "create_task"}

    def _binding_name(self, node: ast.AST) -> str | None:
        return node.id if isinstance(node, ast.Name) else None

    def _record_task(self, target: ast.AST, call: ast.Call, node: ast.AST) -> None:
        if not self._is_task_factory(self.dotted(call.func)):
            return
        self.claimed_task_calls.add(id(call))
        coroutine = call.args[0] if call.args else None
        if not isinstance(coroutine, ast.Call):
            self.diagnostic(
                node,
                "unsupported_task",
                "create_task requires a direct coroutine call assigned to a simple name",
            )
            return
        name = self._binding_name(target)
        if name is None:
            self.diagnostic(
                target,
                "unsupported_task_binding",
                "task result must be assigned to a simple name",
            )
            return
        identifier = f"task:{self.scope + '.' if self.scope else ''}{name}"
        function_name = self.dotted(coroutine.func)
        spec = TaskSpec(
            identifier,
            name,
            self.scope,
            function_name,
            coroutine,
            self.location(call),
            self.conditional,
        )
        self.tasks.append(spec)
        self.task_bindings[(self.scope, name)] = identifier

    def _record_lock_assignment(self, target: ast.AST, value: ast.AST) -> None:
        if not isinstance(target, ast.Name) or not isinstance(value, ast.Call):
            return
        if self.dotted(value.func) not in {"asyncio.Lock", "Lock"}:
            return
        scope = self.scope
        identifier = f"lock:{scope + '.' if scope else ''}{target.id}"
        self.lock_bindings[(scope, target.id)] = identifier

    def visit_AsyncFunctionDef(self, node: ast.AsyncFunctionDef) -> None:
        qualified = f"{self.scope}.{node.name}" if self.scope else node.name
        self.functions[qualified] = node
        old_scope = self.scope
        self.scope_stack.append(old_scope)
        self.scope = qualified
        for statement in node.body:
            self.visit(statement)
        self.scope = self.scope_stack.pop()

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        qualified = f"{self.scope}.{node.name}" if self.scope else node.name
        old_scope = self.scope
        self.scope_stack.append(old_scope)
        self.scope = qualified
        for statement in node.body:
            self.visit(statement)
        self.scope = self.scope_stack.pop()

    def visit_Assign(self, node: ast.Assign) -> None:
        if isinstance(node.value, ast.Call) and self._is_task_factory(self.dotted(node.value.func)):
            for target in node.targets:
                self._record_task(target, node.value, node)
        else:
            for target in node.targets:
                self._record_lock_assignment(target, node.value)
        self.generic_visit(node)

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        if isinstance(node.value, ast.Call) and self._is_task_factory(self.dotted(node.value.func)):
            self._record_task(node.target, node.value, node)
        elif node.value is not None:
            self._record_lock_assignment(node.target, node.value)
        self.generic_visit(node)

    def visit_If(self, node: ast.If) -> None:
        self.visit(node.test)
        old = self.conditional
        self.conditional = True
        for statement in node.body + node.orelse:
            self.visit(statement)
        self.conditional = old

    def visit_While(self, node: ast.While) -> None:
        self.visit(node.test)
        old = self.conditional
        self.conditional = True
        for statement in node.body + node.orelse:
            self.visit(statement)
        self.conditional = old

    def visit_For(self, node: ast.For) -> None:
        self.visit(node.iter)
        old = self.conditional
        self.conditional = True
        for statement in node.body + node.orelse:
            self.visit(statement)
        self.conditional = old

    def visit_AsyncFor(self, node: ast.AsyncFor) -> None:
        self.visit(node.iter)
        old = self.conditional
        self.conditional = True
        for statement in node.body + node.orelse:
            self.visit(statement)
        self.conditional = old

    def visit_Try(self, node: ast.Try) -> None:
        old = self.conditional
        self.conditional = True
        for statement in node.body + node.handlers + node.orelse:
            self.visit(statement)
        self.conditional = old
        for statement in node.finalbody:
            self.visit(statement)

    def visit_Match(self, node: ast.Match) -> None:
        self.visit(node.subject)
        old = self.conditional
        self.conditional = True
        for case in node.cases:
            for statement in case.body:
                self.visit(statement)
        self.conditional = old

    def visit_Call(self, node: ast.Call) -> None:
        name = self.dotted(node.func)
        if self._is_task_factory(name) and id(node) not in self.claimed_task_calls:
            self.diagnostic(
                node,
                "unsupported_task",
                "task creation must be assigned to a simple name",
            )
        elif name in {"asyncio.ensure_future", "ensure_future"}:
            self.diagnostic(node, "unsupported_task", "ensure_future is not modeled")
        elif name in {"asyncio.gather", "gather"}:
            self.diagnostic(node, "unsupported_join", "gather is not modeled as individual task joins")
        elif name.endswith(".create_task") and not self._is_task_factory(name):
            self.diagnostic(node, "unsupported_task_group", "TaskGroup task creation is not modeled")
        self.generic_visit(node)

    def visit_AsyncWith(self, node: ast.AsyncWith) -> None:
        for item in node.items:
            self.visit(item.context_expr)
        for statement in node.body:
            self.visit(statement)


class _ExpressionProcessor(ast.NodeVisitor):
    def __init__(self, analyzer: _Analyzer, task: TaskSpec, state: FlowState):
        self.analyzer = analyzer
        self.task = task
        self.state = state
        self.await_context = False

    def visit_Await(self, node: ast.Await) -> None:
        self.state = self.analyzer.process_await(self.task, self.state, node)
        was_awaiting = self.await_context
        self.await_context = True
        self.generic_visit(node.value)
        self.await_context = was_awaiting

    def visit_Call(self, node: ast.Call) -> None:
        name = self.analyzer.indexer.dotted(node.func)
        if name.endswith(".release"):
            lock = self.analyzer.resolve_lock(node.func.value, self.task)
            self.state.held.pop(lock, None)
        elif name.endswith(".acquire") and not self.await_context:
            self.analyzer.diagnostic(
                node,
                "unsupported_lock_acquire",
                "lock.acquire() must be awaited directly",
            )
        self.generic_visit(node)

    def visit_Lambda(self, node: ast.Lambda) -> None:
        return

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        return

    def visit_AsyncFunctionDef(self, node: ast.AsyncFunctionDef) -> None:
        return


class _Analyzer:
    def __init__(self, source: str, file: str, limits: AnalysisLimits):
        self.source = source
        self.file = file
        self.limits = limits
        self.tree = ast.parse(source, filename=file)
        self.indexer = _Indexer(file)
        self.indexer.visit(self.tree)
        self.diagnostics = list(self.indexer.diagnostics)
        self.edges: list[Edge] = []
        self.edge_keys: set[Edge] = set()
        self.limit_diagnostics: set[str] = set()
        self.path_limit_reported = False
        self.task_specs: list[TaskSpec] = []
        self.task_by_id: dict[str, TaskSpec] = {}
        self.function_aliases: dict[str, str] = {}
        self.lock_creation_bindings = self.indexer.lock_bindings
        self.task_lock_context: dict[str, dict[str, str]] = {}
        self._prepare_tasks()

    def location(self, node: ast.AST) -> Location:
        return Location(self.file, getattr(node, "lineno", 1), getattr(node, "col_offset", 0) + 1)

    def diagnostic(self, node: ast.AST, code: str, message: str) -> None:
        item = {"code": code, "message": message, "location": self.location(node).json()}
        if item not in self.diagnostics:
            self.diagnostics.append(item)

    def _prepare_tasks(self) -> None:
        specs = list(self.indexer.tasks)
        for node in ast.walk(self.tree):
            if not isinstance(node, ast.Call):
                continue
            if self.indexer.dotted(node.func) not in {"asyncio.run", "run"}:
                continue
            if not node.args or not isinstance(node.args[0], ast.Call):
                self.diagnostic(node, "unsupported_root_task", "asyncio.run requires a direct coroutine call")
                continue
            coroutine = node.args[0]
            function_name = self.indexer.dotted(coroutine.func)
            spec = TaskSpec(
                f"task:{function_name}",
                function_name.rsplit(".", 1)[-1],
                "",
                function_name,
                coroutine,
                self.location(node),
                False,
                True,
            )
            specs.append(spec)
        if len(specs) > self.limits.max_tasks:
            excess = specs[self.limits.max_tasks :]
            specs = specs[: self.limits.max_tasks]
            node = excess[0].call
            self.diagnostic(
                node,
                "task_limit",
                f"analysis stopped at max_tasks={self.limits.max_tasks}",
            )
        for spec in specs:
            if spec.identifier in self.task_by_id:
                self.diagnostic(
                    spec.call,
                    "duplicate_task_binding",
                    f"task binding {spec.name!r} has multiple static assignments",
                )
                continue
            self.task_specs.append(spec)
            self.task_by_id[spec.identifier] = spec
            if spec.function in self.indexer.functions:
                self.function_aliases[spec.function.rsplit(".", 1)[-1]] = spec.function

    @staticmethod
    def _canonical_resource(text: str, scope: str = "") -> str:
        if scope and "." not in text:
            return f"lock:{scope}.{text}"
        return f"lock:{text}"

    def _resolve_function(self, name: str) -> str | None:
        if name in self.indexer.functions:
            return name
        candidate = self.function_aliases.get(name.rsplit(".", 1)[-1])
        if candidate is not None:
            return candidate
        matches = [key for key in self.indexer.functions if key.rsplit(".", 1)[-1] == name]
        return matches[0] if len(matches) == 1 else None

    @staticmethod
    def _call_arguments(call: ast.Call, definition: ast.AsyncFunctionDef) -> dict[str, ast.AST]:
        parameters = [*definition.args.posonlyargs, *definition.args.args]
        result = {
            parameter.arg: argument
            for parameter, argument in zip(parameters, call.args, strict=False)
        }
        result.update(
            {
                keyword.arg: keyword.value
                for keyword in call.keywords
                if keyword.arg is not None
            }
        )
        return result

    def _resolve_task_binding(self, scope: str, name: str) -> str | None:
        parts = scope.split(".") if scope else []
        for end in range(len(parts), 0, -1):
            candidate = ".".join(parts[:end])
            binding = self.indexer.task_bindings.get((candidate, name))
            if binding:
                return binding
        return self.indexer.task_bindings.get(("", name))

    def _context_for_spec(self, spec: TaskSpec) -> tuple[dict[str, str], bool]:
        function = self._resolve_function(spec.function)
        if function is None:
            self.diagnostic(
                spec.call,
                "unsupported_task_target",
                f"cannot resolve coroutine function {spec.function!r}",
            )
            return {}, True
        definition = self.indexer.functions[function]
        call_arguments = self._call_arguments(spec.call, definition)
        parameter_locks: dict[str, str] = {}
        ambiguous = False
        parents = [item for item in self.task_specs if item.function == spec.scope]
        parent_parameters: dict[str, str] = {}
        if len(parents) == 1:
            parent_parameters = self.task_lock_context.get(parents[0].identifier, {})
        elif len(parents) > 1:
            parent_contexts = {
                tuple(sorted(self.task_lock_context.get(item.identifier, {}).items()))
                for item in parents
            }
            if len(parent_contexts) == 1:
                parent_parameters = dict(next(iter(parent_contexts)))
            else:
                ambiguous = True
        for parameter, argument in call_arguments.items():
            value = self.indexer.dotted(argument)
            if not value:
                ambiguous = True
                continue
            if value in parent_parameters:
                parameter_locks[parameter] = parent_parameters[value]
            else:
                local_binding = self.lock_creation_bindings.get((spec.scope, value))
                global_binding = self.lock_creation_bindings.get(("", value))
                parameter_locks[parameter] = (
                    local_binding
                    or global_binding
                    or self._canonical_resource(value, spec.scope)
                )
        return parameter_locks, ambiguous

    def resolve_lock(self, node: ast.AST, task: TaskSpec) -> str:
        name = self.indexer.dotted(node)
        if not name:
            return f"lock:unknown@{self.location(node).line}:{self.location(node).column}"
        function = self._resolve_function(task.function)
        if function is not None:
            definition = self.indexer.functions[function]
            arguments = [*definition.args.posonlyargs, *definition.args.args]
            parameter_names = {argument.arg for argument in arguments}
            if name in parameter_names:
                context = self.task_lock_context.get(task.identifier, {})
                return context.get(name, self._canonical_resource(name, function))
            created = self.lock_creation_bindings.get((function, name))
            if created:
                return created
        global_lock = self.lock_creation_bindings.get(("", name))
        if global_lock:
            return global_lock
        return self._canonical_resource(name)

    def _add_edge(self, edge: Edge, node: ast.AST) -> None:
        if edge in self.edge_keys:
            return
        if len(self.edges) >= self.limits.max_edges:
            if "edge_limit" not in self.limit_diagnostics:
                self.diagnostic(
                    node,
                    "edge_limit",
                    f"analysis stopped at max_edges={self.limits.max_edges}",
                )
                self.limit_diagnostics.add("edge_limit")
            return
        self.edge_keys.add(edge)
        self.edges.append(edge)

    def _record_held_owners(self, task: TaskSpec, state: FlowState, node: ast.AST) -> None:
        for lock, held in sorted(state.held.items()):
            edge = Edge(
                lock,
                task.identifier,
                "lock_owned_by",
                held.location,
                held.conditional or state.conditional or task.conditional,
            )
            self._add_edge(edge, node)

    def process_await(self, task: TaskSpec, state: FlowState, node: ast.Await) -> FlowState:
        value = node.value
        if isinstance(value, ast.Call):
            name = self.indexer.dotted(value.func)
            if name.endswith(".acquire"):
                lock = self.resolve_lock(value.func.value, task)
                self._record_held_owners(task, state, node)
                edge = Edge(
                    task.identifier,
                    lock,
                    "lock_wait",
                    self.location(node),
                    state.conditional or task.conditional,
                )
                self._add_edge(edge, node)
                updated = state.copy()
                updated.held[lock] = HeldLock(
                    self.location(node), state.conditional or task.conditional
                )
                return updated
            if name.endswith(".wait"):
                self.diagnostic(
                    node,
                    "unsupported_wait",
                    "event and condition waits are outside the supported model",
                )
            elif name in {"asyncio.gather", "gather"}:
                self.diagnostic(
                    node,
                    "unsupported_join",
                    "gather is not modeled as individual task joins",
                )
            else:
                self.diagnostic(
                    node,
                    "unsupported_await",
                    f"unsupported awaited call {name or '<expression>'}",
                )
            return state
        if isinstance(value, ast.Name):
            target = self._resolve_task_binding(task.function, value.id)
            if target is None:
                self.diagnostic(
                    node,
                    "unknown_task_join",
                    f"await target {value.id!r} is not a statically bound task",
                )
                return state
            self._record_held_owners(task, state, node)
            edge = Edge(
                task.identifier,
                target,
                "task_join",
                self.location(node),
                state.conditional or task.conditional,
            )
            self._add_edge(edge, node)
            return state
        self.diagnostic(
            node,
            "unsupported_await",
            "await target must be a task name or a direct lock.acquire() call",
        )
        return state

    def _process_expression(self, task: TaskSpec, state: FlowState, node: ast.AST) -> FlowState:
        processor = _ExpressionProcessor(self, task, state)
        processor.visit(node)
        return processor.state

    def _normalize_states(self, states: list[FlowState], node: ast.AST) -> list[FlowState]:
        unique: dict[tuple[tuple[tuple[str, Location, bool], ...], bool, bool], FlowState] = {}
        for state in states:
            unique[state.key()] = state
        result = list(unique.values())
        if len(result) <= self.limits.max_paths:
            return result
        if not self.path_limit_reported:
            self.diagnostic(
                node,
                "path_limit",
                f"analysis merged paths at max_paths={self.limits.max_paths}",
            )
            self.path_limit_reported = True
        merged: dict[str, HeldLock] = {}
        for state in result:
            for name, held in state.held.items():
                existing = merged.get(name)
                if existing is None or held.location < existing.location:
                    merged[name] = HeldLock(held.location, True)
        return [FlowState(merged, True, any(state.active for state in result))]

    def _analyze_block(
        self, task: TaskSpec, statements: Iterable[ast.stmt], states: list[FlowState]
    ) -> list[FlowState]:
        current = states
        for statement in statements:
            next_states: list[FlowState] = []
            for state in current:
                if not state.active:
                    next_states.append(state)
                else:
                    next_states.extend(self._analyze_statement(task, statement, state))
            current = self._normalize_states(next_states, statement)
        return current

    def _analyze_statement(
        self, task: TaskSpec, statement: ast.stmt, state: FlowState
    ) -> list[FlowState]:
        if isinstance(statement, ast.AsyncWith):
            states = [state]
            acquired: list[tuple[str, ast.AST]] = []
            for item in statement.items:
                next_states = []
                for current in states:
                    lock = self.resolve_lock(item.context_expr, task)
                    self._record_held_owners(task, current, item.context_expr)
                    edge = Edge(
                        task.identifier,
                        lock,
                        "lock_wait",
                        self.location(item.context_expr),
                        current.conditional or task.conditional,
                    )
                    self._add_edge(edge, item.context_expr)
                    updated = current.copy()
                    updated.held[lock] = HeldLock(
                        self.location(item.context_expr), current.conditional or task.conditional
                    )
                    next_states.append(updated)
                states = next_states
                acquired.append((self.resolve_lock(item.context_expr, task), item.context_expr))
            states = self._analyze_block(task, statement.body, states)
            for current in states:
                for lock, _ in acquired:
                    current.held.pop(lock, None)
            return states

        if isinstance(statement, ast.With):
            for item in statement.items:
                if self.indexer.dotted(item.context_expr).endswith(".acquire"):
                    self.diagnostic(
                        item.context_expr,
                        "unsupported_lock_context",
                        "synchronous with is not modeled as an asyncio lock acquisition",
                    )
            return self._analyze_block(task, statement.body, [state])

        if isinstance(statement, ast.If):
            state_after_test = self._process_expression(task, state, statement.test)
            body_state = state_after_test.copy(conditional=True)
            body = self._analyze_block(task, statement.body, [body_state])
            if statement.orelse:
                else_state = state_after_test.copy(conditional=True)
                other = self._analyze_block(task, statement.orelse, [else_state])
            else:
                other = [state_after_test.copy()]
            return self._normalize_states(body + other, statement)

        if isinstance(statement, (ast.For, ast.AsyncFor, ast.While)):
            if isinstance(statement, ast.While):
                state = self._process_expression(task, state, statement.test)
            else:
                state = self._process_expression(task, state, statement.iter)
            loop_state = state.copy(conditional=True)
            body = self._analyze_block(task, statement.body, [loop_state])
            body = [item for item in body if item.active]
            else_states = self._analyze_block(
                task, statement.orelse, [state.copy(conditional=True)]
            ) if statement.orelse else []
            return self._normalize_states([state] + body + else_states, statement)

        if isinstance(statement, ast.Try):
            paths: list[FlowState] = []
            body = self._analyze_block(task, statement.body, [state.copy(conditional=True)])
            body = self._analyze_block(task, statement.orelse, body)
            paths.extend(body)
            for handler in statement.handlers:
                paths.extend(
                    self._analyze_block(
                        task, handler.body, [state.copy(conditional=True)]
                    )
                )
            paths = self._normalize_states(paths, statement)
            return self._analyze_block(task, statement.finalbody, paths)

        if isinstance(statement, ast.Match):
            state = self._process_expression(task, state, statement.subject)
            paths = [state.copy(conditional=True)]
            for case in statement.cases:
                paths.extend(
                    self._analyze_block(
                        task, case.body, [state.copy(conditional=True)]
                    )
                )
            return self._normalize_states(paths, statement)

        if isinstance(statement, (ast.Return, ast.Raise)):
            expression = statement.value if isinstance(statement, ast.Return) else statement.exc
            if expression is not None:
                state = self._process_expression(task, state, expression)
            state.active = False
            return [state]

        if isinstance(statement, (ast.Break, ast.Continue)):
            state.active = False
            return [state]

        if isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            return [state]

        return [self._process_expression(task, state, statement)]

    def _analyze_tasks(self) -> None:
        for _ in range(len(self.task_specs) + 1):
            changed = False
            for task in self.task_specs:
                context, _ = self._context_for_spec(task)
                if self.task_lock_context.get(task.identifier) != context:
                    self.task_lock_context[task.identifier] = context
                    changed = True
            if not changed:
                break
        for task in self.task_specs:
            function = self._resolve_function(task.function)
            if function is None:
                self.diagnostic(
                    task.call,
                    "unsupported_task_target",
                    f"cannot resolve coroutine function {task.function!r}",
                )
                continue
            definition = self.indexer.functions[function]
            states = [FlowState(conditional=task.conditional)]
            states = self._analyze_block(task, definition.body, states)
            _, ambiguous = self._context_for_spec(task)
            if ambiguous and any(
                self.indexer.dotted(node.func).endswith(".acquire")
                for node in ast.walk(definition)
                if isinstance(node, ast.Await) and isinstance(node.value, ast.Call)
            ):
                self.diagnostic(
                    task.call,
                    "ambiguous_lock_binding",
                    "lock arguments could not be resolved to one static resource",
                )

    def build(self) -> dict[str, object]:
        self._diagnose_unsupported_awaits()
        self._analyze_tasks()
        return self._report()

    def _diagnose_unsupported_awaits(self) -> None:
        for function in self.indexer.functions.values():
            for node in ast.walk(function):
                if not isinstance(node, ast.Await) or not isinstance(node.value, ast.Call):
                    continue
                name = self.indexer.dotted(node.value.func)
                if name.endswith(".wait"):
                    self.diagnostic(
                        node,
                        "unsupported_wait",
                        "event and condition waits are outside the supported model",
                    )
                elif name in {"asyncio.gather", "gather"}:
                    self.diagnostic(
                        node,
                        "unsupported_join",
                        "gather is not modeled as individual task joins",
                    )
                elif not name.endswith(".acquire"):
                    self.diagnostic(
                        node,
                        "unsupported_await",
                        f"unsupported awaited call {name or '<expression>'}",
                    )

    def _report(self) -> dict[str, object]:
        nodes_by_id: dict[str, dict[str, str]] = {}
        for task in self.task_specs:
            nodes_by_id[task.identifier] = {"id": task.identifier, "type": "task"}
        for edge in self.edges:
            for identifier in (edge.source, edge.target):
                node_type = "lock" if identifier.startswith("lock:") else "task"
                nodes_by_id[identifier] = {"id": identifier, "type": node_type}
        findings = self._find_cycles()
        edges = sorted(
            self.edges,
            key=lambda edge: (
                edge.location.line,
                edge.location.column,
                edge.source,
                edge.target,
                edge.kind,
            ),
        )
        diagnostics = sorted(
            self.diagnostics,
            key=lambda item: (
                item["location"]["line"],
                item["location"]["column"],
                item["code"],
                item["message"],
            ),
        )
        return {
            "file": self.file,
            "findings": findings,
            "diagnostics": diagnostics,
            "graph": {
                "nodes": [nodes_by_id[name] for name in sorted(nodes_by_id)],
                "edges": [edge.json() for edge in edges],
            },
        }

    def _find_cycles(self) -> list[dict[str, object]]:
        adjacency: dict[str, list[Edge]] = {}
        for edge in self.edges:
            adjacency.setdefault(edge.source, []).append(edge)
        for edges in adjacency.values():
            edges.sort(key=lambda edge: (edge.target, edge.kind, edge.location))
        findings: dict[tuple[tuple[str, str, int, int], ...], dict[str, object]] = {}
        node_names = sorted(adjacency)
        cycle_limit_hit = False
        search_states = 0
        search_limit_hit = False

        def walk(start: str, node: str, path: list[Edge], seen: set[str]) -> None:
            nonlocal cycle_limit_hit, search_states, search_limit_hit
            if (
                cycle_limit_hit
                or search_limit_hit
                or len(path) >= self.limits.max_cycle_length
            ):
                return
            for edge in adjacency.get(node, []):
                search_states += 1
                if search_states > self.limits.max_search_states:
                    search_limit_hit = True
                    return
                if edge.target == start:
                    cycle = path + [edge]
                    signature_items = [
                        (item.source, item.target, item.location.line, item.location.column)
                        for item in cycle
                    ]
                    rotations = [
                        tuple(signature_items[index:] + signature_items[:index])
                        for index in range(len(signature_items))
                    ]
                    signature = min(rotations)
                    if signature in findings:
                        continue
                    if len(findings) >= self.limits.max_cycles:
                        cycle_limit_hit = True
                        return
                    conditional = any(item.conditional for item in cycle)
                    if conditional:
                        confidence = "requires_path_conditions"
                    elif any(item.kind != "task_join" for item in cycle):
                        confidence = "requires_runtime_assumptions"
                    else:
                        confidence = "definite_structural"
                    findings[signature] = {
                        "kind": "wait_for_cycle",
                        "confidence": confidence,
                        "witness": [
                            {
                                "from": item.source,
                                "to": item.target,
                                "kind": item.kind,
                                "location": item.location.json(),
                            }
                            for item in cycle
                        ],
                    }
                elif edge.target not in seen and edge.target in adjacency and edge.target >= start:
                    walk(start, edge.target, path + [edge], seen | {edge.target})
                    if cycle_limit_hit:
                        return

        for start in node_names:
            walk(start, start, [], {start})
            if cycle_limit_hit:
                break
        if cycle_limit_hit:
            self.diagnostics.append(
                {
                    "code": "cycle_limit",
                    "message": f"cycle search stopped at max_cycles={self.limits.max_cycles}",
                    "location": {"file": self.file, "line": 1, "column": 1},
                }
            )
        if search_limit_hit:
            self.diagnostics.append(
                {
                    "code": "cycle_search_limit",
                    "message": (
                        "cycle search stopped at "
                        f"max_search_states={self.limits.max_search_states}"
                    ),
                    "location": {"file": self.file, "line": 1, "column": 1},
                }
            )
        return [findings[key] for key in sorted(findings)]


def analyze_source(
    source: str,
    file: str = "<string>",
    limits: AnalysisLimits | None = None,
) -> dict[str, object]:
    limits = limits or AnalysisLimits()
    try:
        analyzer = _Analyzer(source, file, limits)
    except SyntaxError as exc:
        return {
            "file": file,
            "findings": [],
            "diagnostics": [
                {
                    "code": "syntax_error",
                    "message": exc.msg,
                    "location": {
                        "file": file,
                        "line": exc.lineno or 1,
                        "column": exc.offset or 1,
                    },
                }
            ],
            "graph": {"nodes": [], "edges": []},
        }
    return analyzer.build()


def analyze_file(path: Path, limits: AnalysisLimits | None = None) -> dict[str, object]:
    try:
        source = path.read_text(encoding="utf-8")
    except (OSError, UnicodeError) as exc:
        return {
            "file": str(path),
            "findings": [],
            "diagnostics": [
                {
                    "code": "input_error",
                    "message": str(exc),
                    "location": {"file": str(path), "line": 1, "column": 1},
                }
            ],
            "graph": {"nodes": [], "edges": []},
        }
    return analyze_source(source, str(path), limits)
