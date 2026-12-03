"""Conservative, intra-function analysis for Python binary parsers."""

from __future__ import annotations

import ast
import operator
import re
import struct
from dataclasses import dataclass, replace
from typing import Iterable

_BYTE_NAMES = {
    "blob",
    "body",
    "buf",
    "buffer",
    "data",
    "frame",
    "input",
    "message",
    "packet",
    "payload",
    "raw",
    "reader",
    "source",
    "stream",
    "wire",
}
_PARSER_NAME = re.compile(
    r"parse|decode|deserialize|unpack|read|consume|extract|packet|frame", re.I
)
_NUMERIC_PARAMETER = re.compile(
    r"^(?:n|limit|capacity|nbytes|bufsize|(?:max_)?(?:num|byte|item|record|payload|field)?_?(?:len|length|size|count|offset|start|end|pos|position|index|remaining))$",
    re.I,
)
_READ_METHODS = {
    "read",
    "read1",
    "readall",
    "readexactly",
    "readpartial",
    "recv",
    "recvfrom",
}
_ALLOCATION_NAMES = {
    "bytearray",
    "bytes",
    "array",
    "zeros",
    "empty",
    "full",
    "create_string_buffer",
}
_BINARY_TYPES = {
    "b": (True, False),
    "B": (False, False),
    "h": (True, False),
    "H": (False, False),
    "i": (True, False),
    "I": (False, False),
    "l": (True, False),
    "L": (False, False),
    "q": (True, False),
    "Q": (False, False),
    "n": (True, True),
    "N": (False, True),
}


@dataclass(frozen=True)
class _Value:
    tainted: bool = False
    integer: bool = False
    lower: int | None = None
    upper: int | None = None
    constant: int | None = None
    sequence: bool = False
    bytes_like: bool = False
    items: tuple[_Value, ...] | None = None
    confidence: str = "unknown"
    bound_reason: str | None = None
    unknown_state: str | None = None


def _constant(value: int) -> _Value:
    return _Value(
        integer=True,
        lower=value,
        upper=value,
        constant=value,
        confidence="high",
        bound_reason="constant value",
    )


def _has_byte_annotation(annotation: ast.AST | None) -> bool:
    if annotation is None:
        return False
    byte_types = {"bytes", "bytearray", "memoryview", "bytestring", "buffer"}
    return any(
        (isinstance(node, ast.Name) and node.id.lower() in byte_types)
        or (isinstance(node, ast.Attribute) and node.attr.lower() in byte_types)
        for node in ast.walk(annotation)
    )


def _tainted_parameter(name: str) -> _Value:
    normalized = name.lower()
    if normalized in _BYTE_NAMES or normalized.endswith(
        (
            "_data",
            "_buffer",
            "_payload",
            "_packet",
            "_bytes",
            "_blob",
            "_input",
            "_raw",
            "_wire",
            "_frame",
            "_message",
            "_content",
        )
    ):
        return _Value(
            tainted=True,
            sequence=True,
            bytes_like=True,
            unknown_state="attacker_controlled_bytes",
        )
    if _NUMERIC_PARAMETER.fullmatch(normalized):
        return _Value(tainted=True, integer=True, unknown_state="unbounded_numeric_parameter")
    return _Value()


def _merge(left: _Value, right: _Value) -> _Value:
    lower = (
        min(left.lower, right.lower) if left.lower is not None and right.lower is not None else None
    )
    upper = (
        max(left.upper, right.upper) if left.upper is not None and right.upper is not None else None
    )
    constant = left.constant if left.constant == right.constant else None
    items = None
    if left.items is not None and right.items is not None and len(left.items) == len(right.items):
        items = tuple(_merge(a, b) for a, b in zip(left.items, right.items, strict=True))
    tainted = left.tainted or right.tainted
    confidence = "unknown"
    if upper is not None:
        confidence = "high" if left.confidence == right.confidence == "high" else "medium"
    unknown_state = None
    if tainted and upper is None:
        unknown_state = (
            left.unknown_state
            if left.unknown_state == right.unknown_state
            else "unbounded_branch_merge"
        )
    return _Value(
        tainted=tainted,
        integer=left.integer and right.integer,
        lower=lower,
        upper=upper,
        constant=constant,
        sequence=left.sequence or right.sequence,
        bytes_like=left.bytes_like and right.bytes_like,
        items=items,
        confidence=confidence,
        bound_reason="upper bound merged across reachable paths" if upper is not None else None,
        unknown_state=unknown_state,
    )


def _name(node: ast.AST) -> str | None:
    return node.id if isinstance(node, ast.Name) else None


def _literal_int(node: ast.AST) -> int | None:
    if (
        isinstance(node, ast.Constant)
        and isinstance(node.value, int)
        and not isinstance(node.value, bool)
    ):
        return node.value
    if isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.USub, ast.UAdd)):
        value = _literal_int(node.operand)
        if value is not None:
            return -value if isinstance(node.op, ast.USub) else value
    return None


def _byte_width(node: ast.AST) -> int | None:
    if not isinstance(node, ast.Subscript) or not isinstance(node.slice, ast.Slice):
        return None
    lower = _literal_int(node.slice.lower) if node.slice.lower is not None else 0
    upper = _literal_int(node.slice.upper) if node.slice.upper is not None else None
    step = _literal_int(node.slice.step) if node.slice.step is not None else 1
    if lower is None or upper is None or step is None or step <= 0 or upper < lower:
        return None
    return (upper - lower + step - 1) // step


def _format_integer_values(format_string: str) -> list[tuple[int, int] | None] | None:
    """Return bounds for scalar struct fields when the format is statically known."""
    prefix = "@"
    body = format_string
    if body and body[0] in "@=<>!":
        prefix, body = body[0], body[1:]
    fields: list[tuple[int, int] | None] = []
    cursor = 0
    try:
        while cursor < len(body):
            match = re.match(r"(\d*)([xcbB?hHiIlLqQnNefdspP])", body[cursor:])
            if match is None:
                return None
            count = int(match.group(1) or "1")
            code = match.group(2)
            cursor += match.end()
            if code == "x":
                continue
            if code in "sp":
                fields.append(None)
                continue
            if code == "c":
                fields.extend([None] * count)
                continue
            signed_info = _BINARY_TYPES.get(code)
            if signed_info is None:
                fields.extend([None] * count)
                continue
            signed, native_only = signed_info
            if native_only and prefix not in "@=":
                return None
            bits = struct.calcsize(prefix + code) * 8
            bounds = (-(1 << (bits - 1)), (1 << (bits - 1)) - 1) if signed else (0, (1 << bits) - 1)
            fields.extend([bounds] * count)
            if len(fields) > 4096:
                return None
    except (struct.error, OverflowError):
        return None
    return fields


class _FunctionAnalyzer:
    def __init__(self, node: ast.FunctionDef | ast.AsyncFunctionDef, qualified_name: str):
        self.node = node
        self.qualified_name = qualified_name
        self.findings: list[dict[str, object]] = []
        self.environment: dict[str, _Value] = {}
        arguments = [*node.args.posonlyargs, *node.args.args, *node.args.kwonlyargs]
        if node.args.vararg is not None:
            arguments.append(node.args.vararg)
        if node.args.kwarg is not None:
            arguments.append(node.args.kwarg)
        for argument in arguments:
            value = _tainted_parameter(argument.arg)
            if _has_byte_annotation(argument.annotation):
                value = _Value(
                    tainted=True,
                    sequence=True,
                    bytes_like=True,
                    unknown_state="attacker_controlled_bytes",
                )
            self.environment[argument.arg] = value

    def analyze(self) -> list[dict[str, object]]:
        self._analyze_block(self.node.body, self.environment)
        return self.findings

    def _evaluate(self, node: ast.AST | None, environment: dict[str, _Value]) -> _Value:
        if node is None:
            return _Value()
        if isinstance(node, ast.Constant):
            if isinstance(node.value, int) and not isinstance(node.value, bool):
                return _constant(node.value)
            if isinstance(node.value, (bytes, str, tuple, list)):
                return _Value(sequence=True, bytes_like=isinstance(node.value, bytes))
            return _Value()
        if isinstance(node, ast.Name):
            return environment.get(node.id, _Value())
        if isinstance(node, ast.Attribute):
            owner = self._evaluate(node.value, environment)
            if node.attr.lower() in _BYTE_NAMES:
                return _Value(
                    tainted=True,
                    sequence=True,
                    bytes_like=True,
                    unknown_state="attacker_controlled_bytes",
                )
            return owner
        if isinstance(node, ast.Subscript):
            owner = self._evaluate(node.value, environment)
            if owner.items is not None:
                index = _literal_int(node.slice)
                if index is not None:
                    adjusted = index if index >= 0 else len(owner.items) + index
                    if 0 <= adjusted < len(owner.items):
                        return owner.items[adjusted]
            if isinstance(node.slice, ast.Slice):
                return _Value(
                    tainted=owner.tainted,
                    sequence=True,
                    bytes_like=owner.bytes_like,
                    unknown_state=owner.unknown_state,
                )
            if owner.bytes_like:
                return _Value(
                    tainted=owner.tainted,
                    integer=True,
                    lower=0,
                    upper=255,
                    confidence="medium",
                    bound_reason="single-byte extraction",
                    unknown_state=owner.unknown_state if owner.tainted else None,
                )
            return _Value(
                tainted=owner.tainted,
                unknown_state="unsupported_indexed_value" if owner.tainted else None,
            )
        if isinstance(node, ast.UnaryOp):
            value = self._evaluate(node.operand, environment)
            if isinstance(node.op, ast.Not):
                return _Value(integer=True)
            if isinstance(node.op, (ast.USub, ast.UAdd)) and value.integer:
                if isinstance(node.op, ast.UAdd):
                    return value
                lower = -value.upper if value.upper is not None else None
                upper = -value.lower if value.lower is not None else None
                constant = -value.constant if value.constant is not None else None
                return replace(value, lower=lower, upper=upper, constant=constant)
            return value
        if isinstance(node, ast.BinOp):
            left = self._evaluate(node.left, environment)
            right = self._evaluate(node.right, environment)
            if isinstance(node.op, ast.Mult) and (left.sequence or right.sequence):
                return _Value(
                    tainted=left.tainted or right.tainted,
                    sequence=True,
                    bytes_like=left.bytes_like or right.bytes_like,
                    unknown_state="attacker_controlled_allocation"
                    if left.tainted or right.tainted
                    else None,
                )
            if left.integer and right.integer:
                return self._arithmetic_value(node.op, left, right)
            return _Value(
                tainted=left.tainted or right.tainted,
                sequence=left.sequence or right.sequence,
                bytes_like=left.bytes_like or right.bytes_like,
                unknown_state="unsupported_arithmetic" if left.tainted or right.tainted else None,
            )
        if isinstance(node, ast.IfExp):
            return _merge(
                self._evaluate(node.body, environment), self._evaluate(node.orelse, environment)
            )
        if isinstance(node, (ast.List, ast.Tuple, ast.Set)):
            values = tuple(self._evaluate(item, environment) for item in node.elts)
            tainted = any(value.tainted for value in values)
            return _Value(
                tainted=tainted,
                sequence=True,
                items=values if isinstance(node, ast.Tuple) else None,
                unknown_state="attacker_controlled_sequence" if tainted else None,
            )
        if isinstance(node, ast.JoinedStr):
            values = [
                self._evaluate(value.value, environment)
                for value in node.values
                if isinstance(value, ast.FormattedValue)
            ]
            tainted = any(value.tainted for value in values)
            return _Value(
                tainted=tainted,
                sequence=True,
                unknown_state="attacker_controlled_string" if tainted else None,
            )
        if isinstance(node, ast.Call):
            return self._evaluate_call(node, environment)
        if isinstance(node, ast.Compare):
            return _Value(integer=True)
        if isinstance(node, ast.BoolOp):
            values = [self._evaluate(value, environment) for value in node.values]
            return _Value(tainted=any(value.tainted for value in values), integer=True)
        if isinstance(node, ast.Dict):
            values = [
                self._evaluate(value, environment) for value in node.values if value is not None
            ]
            tainted = any(value.tainted for value in values)
            return _Value(
                tainted=tainted,
                sequence=True,
                unknown_state="attacker_controlled_mapping" if tainted else None,
            )
        return _Value()

    def _evaluate_call(self, node: ast.Call, environment: dict[str, _Value]) -> _Value:
        arguments = [self._evaluate(argument, environment) for argument in node.args]
        keywords = {
            keyword.arg: self._evaluate(keyword.value, environment)
            for keyword in node.keywords
            if keyword.arg
        }
        all_values = [*arguments, *keywords.values()]
        tainted = any(value.tainted for value in all_values)
        name = node.func.id if isinstance(node.func, ast.Name) else None
        attribute = node.func.attr if isinstance(node.func, ast.Attribute) else None
        owner_name = (
            node.func.value.id
            if isinstance(node.func, ast.Attribute) and isinstance(node.func.value, ast.Name)
            else None
        )

        if name == "min" and all_values:
            upper_bounds = [value.upper for value in all_values if value.upper is not None]
            lower_bounds = [value.lower for value in all_values if value.lower is not None]
            upper = min(upper_bounds) if upper_bounds else None
            lower = min(lower_bounds) if len(lower_bounds) == len(all_values) else None
            confidence = (
                "high"
                if upper is not None and any(value.constant is not None for value in all_values)
                else "medium"
            )
            return _Value(
                tainted=tainted,
                integer=all(value.integer for value in all_values),
                lower=lower,
                upper=upper,
                confidence=confidence if upper is not None else "unknown",
                bound_reason="minimum operation caps the value" if upper is not None else None,
                unknown_state="unbounded_minimum_input" if tainted and upper is None else None,
            )
        if name == "max" and all_values:
            lower_bounds = [value.lower for value in all_values if value.lower is not None]
            upper_bounds = [value.upper for value in all_values if value.upper is not None]
            lower = max(lower_bounds) if len(lower_bounds) == len(all_values) else None
            upper = max(upper_bounds) if len(upper_bounds) == len(all_values) else None
            return _Value(
                tainted=tainted,
                integer=all(value.integer for value in all_values),
                lower=lower,
                upper=upper,
                confidence="high" if upper is not None else "unknown",
                bound_reason="maximum of bounded values" if upper is not None else None,
                unknown_state="unbounded_maximum_input" if tainted and upper is None else None,
            )
        if name == "len" and arguments:
            return _Value(
                tainted=arguments[0].tainted,
                integer=True,
                unknown_state="attacker_controlled_length" if arguments[0].tainted else None,
            )
        if name == "ord" and arguments:
            return _Value(
                tainted=arguments[0].tainted,
                integer=True,
                lower=0,
                upper=0x10FFFF,
                confidence="medium",
                bound_reason="Unicode code point range",
                unknown_state=arguments[0].unknown_state,
            )
        if name == "int":
            if arguments and arguments[0].integer:
                return arguments[0]
            return _Value(
                tainted=tainted,
                integer=True,
                unknown_state="integer_conversion_width_unknown" if tainted else None,
            )
        if name in {"bytearray", "bytes"}:
            if arguments and arguments[0].integer:
                return _Value(
                    tainted=arguments[0].tainted,
                    sequence=True,
                    bytes_like=True,
                    unknown_state="attacker_controlled_allocation"
                    if arguments[0].tainted
                    else None,
                )
            return _Value(
                tainted=tainted,
                sequence=True,
                bytes_like=True,
                unknown_state="attacker_controlled_bytes" if tainted else None,
            )
        if name in _ALLOCATION_NAMES or attribute in _ALLOCATION_NAMES:
            return _Value(
                tainted=tainted,
                sequence=True,
                unknown_state="attacker_controlled_allocation" if tainted else None,
            )
        if owner_name == "int" and attribute == "from_bytes" and arguments:
            source = arguments[0]
            width = _byte_width(node.args[0])
            signed = keywords.get("signed", _Value()).constant == 1
            if "signed" not in keywords and len(arguments) >= 3:
                signed = arguments[2].constant == 1
            if width is None or width == 0:
                lower = upper = None
                confidence = "unknown"
                reason = None
                unknown_state = "integer_conversion_width_unknown"
            else:
                bits = width * 8
                lower, upper = (
                    (-(1 << (bits - 1)), (1 << (bits - 1)) - 1) if signed else (0, (1 << bits) - 1)
                )
                confidence = "medium"
                reason = f"integer conversion from at most {width} bytes"
                unknown_state = None
            return _Value(
                tainted=source.tainted,
                integer=True,
                lower=lower,
                upper=upper,
                confidence=confidence,
                bound_reason=reason,
                unknown_state=unknown_state if source.tainted else None,
            )
        is_struct_unpack = (
            owner_name == "struct" and attribute in {"unpack", "unpack_from"}
        ) or name in {"unpack", "unpack_from"}
        if is_struct_unpack and node.args:
            format_node = node.args[0]
            format_string = (
                format_node.value
                if isinstance(format_node, ast.Constant) and isinstance(format_node.value, str)
                else None
            )
            fields = _format_integer_values(format_string) if format_string is not None else None
            items = None
            if fields is not None:
                items = tuple(
                    _Value(
                        tainted=True,
                        integer=True,
                        lower=bounds[0] if bounds is not None else None,
                        upper=bounds[1] if bounds is not None else None,
                        confidence="medium" if bounds is not None else "unknown",
                        bound_reason="fixed-width struct field" if bounds is not None else None,
                        unknown_state="unsupported_struct_field" if bounds is None else None,
                    )
                    for bounds in fields
                )
            return _Value(
                tainted=True,
                sequence=True,
                items=items,
                unknown_state="fixed_width_struct_values"
                if items is not None
                else "unknown_struct_format",
            )
        if attribute in _READ_METHODS:
            return _Value(
                tainted=True,
                sequence=True,
                bytes_like=True,
                unknown_state="attacker_controlled_read_result",
            )
        if name == "memoryview":
            return _Value(
                tainted=tainted,
                sequence=True,
                bytes_like=True,
                unknown_state="attacker_controlled_bytes" if tainted else None,
            )
        if tainted:
            return _Value(
                tainted=True,
                integer=all(value.integer for value in all_values) if all_values else False,
                unknown_state="unsupported_call_transform",
            )
        return _Value()

    def _arithmetic_value(self, operation: ast.operator, left: _Value, right: _Value) -> _Value:
        lower: int | None = None
        upper: int | None = None
        if isinstance(operation, ast.Add):
            if left.lower is not None and right.lower is not None:
                lower = left.lower + right.lower
            if left.upper is not None and right.upper is not None:
                upper = left.upper + right.upper
        elif isinstance(operation, ast.Sub):
            if left.lower is not None and right.upper is not None:
                lower = left.lower - right.upper
            if left.upper is not None and right.lower is not None:
                upper = left.upper - right.lower
        elif isinstance(operation, ast.Mult):
            if None not in (left.lower, left.upper, right.lower, right.upper):
                products = [
                    left.lower * right.lower,
                    left.lower * right.upper,
                    left.upper * right.lower,
                    left.upper * right.upper,
                ]
                lower, upper = min(products), max(products)
        elif isinstance(operation, (ast.FloorDiv, ast.Div)):
            if (
                right.lower == right.upper
                and right.lower not in (None, 0)
                and left.lower is not None
                and left.upper is not None
            ):
                quotients = [left.lower // right.lower, left.upper // right.lower]
                lower, upper = min(quotients), max(quotients)
        elif isinstance(operation, ast.Mod):
            if right.lower == right.upper and right.lower not in (None, 0):
                magnitude = abs(right.lower)
                lower, upper = (0, magnitude - 1) if right.lower > 0 else (-(magnitude - 1), 0)

        if left.constant is not None and right.constant is not None:
            try:
                operation_function = {
                    ast.Add: operator.add,
                    ast.Sub: operator.sub,
                    ast.Mult: operator.mul,
                    ast.FloorDiv: operator.floordiv,
                    ast.Div: operator.floordiv,
                    ast.Mod: operator.mod,
                }.get(type(operation))
                if operation_function is not None:
                    return _constant(operation_function(left.constant, right.constant))
            except ZeroDivisionError:
                pass
        tainted = left.tainted or right.tainted
        return _Value(
            tainted=tainted,
            integer=True,
            lower=lower,
            upper=upper,
            confidence=("high" if left.confidence == right.confidence == "high" else "medium")
            if upper is not None
            else "unknown",
            bound_reason="interval arithmetic" if upper is not None else None,
            unknown_state="unbounded_arithmetic" if tainted and upper is None else None,
        )

    def _record(self, node: ast.AST, sink: str, expression: ast.AST, value: _Value) -> None:
        if not value.tainted:
            return
        bounded = value.upper is not None
        if bounded:
            status = "bounded"
            confidence = value.confidence if value.confidence in {"high", "medium"} else "medium"
            reason = value.bound_reason or "finite upper bound propagated through the function"
            unknown_state = None
        else:
            status = "unknown"
            confidence = "unknown"
            unknown_state = value.unknown_state or (
                "non_integer_flow" if not value.integer else "unresolved_upper_bound"
            )
            reason = unknown_state.replace("_", " ")
        self.findings.append(
            {
                "function": self.qualified_name,
                "line": getattr(node, "lineno", self.node.lineno),
                "column": getattr(node, "col_offset", 0) + 1,
                "sink": sink,
                "expression": ast.unparse(expression),
                "status": status,
                "bound": value.upper,
                "confidence": confidence,
                "reason": reason,
                "unknown_state": unknown_state,
            }
        )

    def _slice_extent(self, node: ast.Subscript, environment: dict[str, _Value]) -> _Value:
        section = node.slice
        if not isinstance(section, ast.Slice):
            return _Value()
        start_node = section.lower
        end_node = section.upper
        step_node = section.step
        start = self._evaluate(start_node, environment) if start_node is not None else _constant(0)
        end = self._evaluate(end_node, environment) if end_node is not None else _Value()
        step = self._evaluate(step_node, environment) if step_node is not None else _constant(1)
        tainted = start.tainted or end.tainted or step.tainted
        if not tainted:
            return _Value()
        if step.tainted or step.lower is None or step.lower < 0:
            return _Value(
                tainted=True,
                integer=True,
                unknown_state=step.unknown_state or "unresolved_slice_step",
            )

        if (
            start_node is not None
            and isinstance(end_node, ast.BinOp)
            and isinstance(end_node.op, ast.Add)
            and start.lower is not None
            and start.lower >= 0
        ):
            start_text = ast.unparse(start_node)
            remaining: ast.AST | None = None
            if ast.unparse(end_node.left) == start_text:
                remaining = end_node.right
            elif ast.unparse(end_node.right) == start_text:
                remaining = end_node.left
            if remaining is not None:
                extent = self._evaluate(remaining, environment)
                if extent.upper is not None and extent.lower is not None and extent.lower >= 0:
                    return _Value(
                        tainted=True,
                        integer=True,
                        lower=0,
                        upper=max(0, extent.upper),
                        confidence=extent.confidence,
                        bound_reason="slice span from offset-plus-length expression",
                    )

        if (
            start.lower is not None
            and start.lower >= 0
            and end.lower is not None
            and end.lower >= 0
            and end.upper is not None
        ):
            return _Value(
                tainted=True,
                integer=True,
                lower=0,
                upper=max(0, end.upper - start.lower),
                confidence="high" if end.confidence == start.confidence == "high" else "medium",
                bound_reason="maximum slice span from nonnegative endpoint bounds",
            )
        unknown_state = (
            start.unknown_state
            if start.tainted and start.unknown_state
            else end.unknown_state
            if end.tainted and end.unknown_state
            else "negative_or_unbounded_slice_endpoint"
        )
        return _Value(tainted=True, integer=True, unknown_state=unknown_state)

    def _inspect_expression(self, expression: ast.AST, environment: dict[str, _Value]) -> None:
        for node in ast.walk(expression):
            if isinstance(node, ast.Subscript):
                if isinstance(node.slice, ast.Slice):
                    self._record(node, "slice", node, self._slice_extent(node, environment))
                else:
                    self._record(node, "index", node.slice, self._evaluate(node.slice, environment))
            elif isinstance(node, ast.Call):
                name = node.func.id if isinstance(node.func, ast.Name) else None
                attribute = node.func.attr if isinstance(node.func, ast.Attribute) else None
                if name in _ALLOCATION_NAMES or attribute in _ALLOCATION_NAMES:
                    if node.args:
                        self._record(
                            node,
                            "allocation",
                            node.args[0],
                            self._evaluate(node.args[0], environment),
                        )
                    for keyword in node.keywords:
                        if keyword.arg in {"length", "size", "count", "shape"}:
                            self._record(
                                node,
                                "allocation",
                                keyword.value,
                                self._evaluate(keyword.value, environment),
                            )
                if attribute in _READ_METHODS:
                    if node.args:
                        self._record(
                            node, "read", node.args[0], self._evaluate(node.args[0], environment)
                        )
                    for keyword in node.keywords:
                        if keyword.arg in {"size", "n", "nbytes", "length"}:
                            self._record(
                                node,
                                "read",
                                keyword.value,
                                self._evaluate(keyword.value, environment),
                            )
                if attribute == "seek" and node.args:
                    position = 0
                elif attribute == "unpack_from" or name == "unpack_from":
                    position = 2
                else:
                    position = None
                if position is not None and len(node.args) > position:
                    self._record(
                        node,
                        "offset",
                        node.args[position],
                        self._evaluate(node.args[position], environment),
                    )
                if attribute in {"seek", "unpack_from"} or name == "unpack_from":
                    for keyword in node.keywords:
                        if keyword.arg == "offset":
                            self._record(
                                node,
                                "offset",
                                keyword.value,
                                self._evaluate(keyword.value, environment),
                            )
            elif isinstance(node, ast.BinOp) and isinstance(node.op, ast.Mult):
                left = self._evaluate(node.left, environment)
                right = self._evaluate(node.right, environment)
                if left.sequence and right.tainted and right.integer:
                    self._record(node, "repetition_count", node.right, right)
                elif right.sequence and left.tainted and left.integer:
                    self._record(node, "repetition_count", node.left, left)

    def _refine(
        self, environment: dict[str, _Value], test: ast.AST, truth: bool
    ) -> dict[str, _Value]:
        refined = dict(environment)
        if isinstance(test, ast.UnaryOp) and isinstance(test.op, ast.Not):
            return self._refine(refined, test.operand, not truth)
        if isinstance(test, ast.BoolOp):
            if isinstance(test.op, ast.And) and truth:
                for item in test.values:
                    refined = self._refine(refined, item, True)
            elif isinstance(test.op, ast.Or) and not truth:
                for item in test.values:
                    refined = self._refine(refined, item, False)
            return refined
        if not isinstance(test, ast.Compare) or len(test.ops) != 1 or len(test.comparators) != 1:
            return refined
        left_node = test.left
        right_node = test.comparators[0]
        left_name = _name(left_node)
        right_name = _name(right_node)
        left_constant = _literal_int(left_node)
        right_constant = _literal_int(right_node)
        comparison = type(test.ops[0])
        if not truth:
            comparison = {
                ast.Lt: ast.GtE,
                ast.LtE: ast.Gt,
                ast.Gt: ast.LtE,
                ast.GtE: ast.Lt,
                ast.Eq: ast.NotEq,
                ast.NotEq: ast.Eq,
            }.get(comparison, comparison)
        if left_name is not None and right_constant is not None:
            self._refine_name(refined, left_name, comparison, right_constant)
        elif right_name is not None and left_constant is not None:
            reverse = {
                ast.Lt: ast.Gt,
                ast.LtE: ast.GtE,
                ast.Gt: ast.Lt,
                ast.GtE: ast.LtE,
                ast.Eq: ast.Eq,
                ast.NotEq: ast.NotEq,
            }.get(comparison, comparison)
            self._refine_name(refined, right_name, reverse, left_constant)
        return refined

    @staticmethod
    def _refine_name(
        environment: dict[str, _Value], name: str, comparison: type[ast.cmpop], constant: int
    ) -> None:
        value = environment.get(name, _Value())
        lower, upper = value.lower, value.upper
        if comparison is ast.Lt:
            ceiling = constant - 1
            upper = min(upper, ceiling) if upper is not None else ceiling
        elif comparison is ast.LtE:
            upper = min(upper, constant) if upper is not None else constant
        elif comparison is ast.Gt:
            floor = constant + 1
            lower = max(lower, floor) if lower is not None else floor
        elif comparison is ast.GtE:
            lower = max(lower, constant) if lower is not None else constant
        elif comparison is ast.Eq:
            lower = upper = constant
        else:
            return
        environment[name] = replace(
            value,
            lower=lower,
            upper=upper,
            constant=constant if lower == upper == constant else None,
            confidence="high" if upper is not None else value.confidence,
            bound_reason="comparison guard" if upper is not None else value.bound_reason,
            unknown_state=None if upper is not None else value.unknown_state,
        )

    def _analyze_block(self, statements: list[ast.stmt], environment: dict[str, _Value]) -> bool:
        current = environment
        for statement in statements:
            if self._analyze_statement(statement, current):
                return True
        environment.clear()
        environment.update(current)
        return False

    def _analyze_statement(self, statement: ast.stmt, environment: dict[str, _Value]) -> bool:
        if isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            return False
        if isinstance(statement, ast.Assign):
            self._inspect_expression(statement.value, environment)
            value = self._evaluate(statement.value, environment)
            for target in statement.targets:
                self._assign(target, value, environment)
            return False
        if isinstance(statement, ast.AnnAssign):
            if statement.value is not None:
                self._inspect_expression(statement.value, environment)
                self._assign(
                    statement.target, self._evaluate(statement.value, environment), environment
                )
            return False
        if isinstance(statement, ast.AugAssign):
            self._inspect_expression(statement.value, environment)
            previous = self._evaluate(statement.target, environment)
            updated = self._arithmetic_value(
                statement.op, previous, self._evaluate(statement.value, environment)
            )
            self._assign(statement.target, updated, environment)
            return False
        if isinstance(statement, ast.Expr):
            self._inspect_expression(statement.value, environment)
            return False
        if isinstance(statement, ast.Return):
            if statement.value is not None:
                self._inspect_expression(statement.value, environment)
            return True
        if isinstance(statement, ast.Raise):
            if statement.exc is not None:
                self._inspect_expression(statement.exc, environment)
            return True
        if isinstance(statement, ast.Assert):
            self._inspect_expression(statement.test, environment)
            if statement.msg is not None:
                self._inspect_expression(statement.msg, environment)
            refined = self._refine(environment, statement.test, True)
            environment.clear()
            environment.update(refined)
            return False
        if isinstance(statement, ast.If):
            self._inspect_expression(statement.test, environment)
            body_environment = self._refine(environment, statement.test, True)
            else_environment = self._refine(environment, statement.test, False)
            body_terminates = self._analyze_block(statement.body, body_environment)
            else_terminates = (
                self._analyze_block(statement.orelse, else_environment)
                if statement.orelse
                else False
            )
            if body_terminates and else_terminates:
                return True
            if body_terminates:
                environment.clear()
                environment.update(else_environment)
            elif else_terminates:
                environment.clear()
                environment.update(body_environment)
            else:
                keys = body_environment.keys() | else_environment.keys()
                merged = {
                    key: _merge(
                        body_environment.get(key, _Value()), else_environment.get(key, _Value())
                    )
                    for key in keys
                }
                environment.clear()
                environment.update(merged)
            return False
        if isinstance(statement, (ast.For, ast.AsyncFor, ast.While)):
            if isinstance(statement, (ast.For, ast.AsyncFor)):
                self._inspect_expression(statement.iter, environment)
                self._assign(statement.target, _Value(), environment)
            else:
                self._inspect_expression(statement.test, environment)
            body_environment = dict(environment)
            self._analyze_block(statement.body, body_environment)
            otherwise_environment = dict(environment)
            self._analyze_block(statement.orelse, otherwise_environment)
            keys = environment.keys() | body_environment.keys() | otherwise_environment.keys()
            merged = {
                key: _merge(
                    environment.get(key, _Value()),
                    _merge(
                        body_environment.get(key, _Value()),
                        otherwise_environment.get(key, _Value()),
                    ),
                )
                for key in keys
            }
            environment.clear()
            environment.update(merged)
            return False
        if isinstance(statement, (ast.With, ast.AsyncWith)):
            for item in statement.items:
                self._inspect_expression(item.context_expr, environment)
                if item.optional_vars is not None:
                    self._assign(item.optional_vars, _Value(), environment)
            return self._analyze_block(statement.body, environment)
        if isinstance(statement, ast.Try):
            base = dict(environment)
            paths: list[dict[str, _Value]] = []
            normal = dict(base)
            self._analyze_block(statement.body, normal)
            paths.append(normal)
            for handler in statement.handlers:
                handler_environment = dict(base)
                if handler.type is not None:
                    self._inspect_expression(handler.type, handler_environment)
                self._analyze_block(handler.body, handler_environment)
                paths.append(handler_environment)
            joined = paths[0]
            for path in paths[1:]:
                keys = joined.keys() | path.keys()
                joined = {
                    key: _merge(joined.get(key, _Value()), path.get(key, _Value())) for key in keys
                }
            self._analyze_block(statement.orelse, joined)
            self._analyze_block(statement.finalbody, joined)
            environment.clear()
            environment.update(joined)
            return False
        for child in ast.iter_child_nodes(statement):
            if isinstance(child, ast.expr):
                self._inspect_expression(child, environment)
        return False

    def _assign(self, target: ast.AST, value: _Value, environment: dict[str, _Value]) -> None:
        if isinstance(target, ast.Name):
            environment[target.id] = value
        elif isinstance(target, (ast.Tuple, ast.List)):
            for index, item in enumerate(target.elts):
                selected = (
                    value.items[index]
                    if value.items is not None and index < len(value.items)
                    else _Value(
                        tainted=value.tainted,
                        unknown_state="unsupported_unpack_assignment" if value.tainted else None,
                    )
                )
                self._assign(item, selected, environment)
        elif isinstance(target, ast.Subscript):
            self._inspect_expression(target, environment)


def _is_parser_function(node: ast.FunctionDef | ast.AsyncFunctionDef) -> bool:
    if _PARSER_NAME.search(node.name):
        return True
    arguments = [*node.args.posonlyargs, *node.args.args, *node.args.kwonlyargs]
    if node.args.vararg is not None:
        arguments.append(node.args.vararg)
    if node.args.kwarg is not None:
        arguments.append(node.args.kwarg)
    if any(argument.arg.lower() in _BYTE_NAMES for argument in arguments):
        return True
    for child in ast.walk(node):
        if isinstance(child, ast.Call):
            if isinstance(child.func, ast.Attribute) and child.func.attr in _READ_METHODS | {
                "from_bytes",
                "unpack",
                "unpack_from",
            }:
                return True
            if isinstance(child.func, ast.Name) and child.func.id in {
                "int",
                "bytearray",
                "bytes",
                "unpack",
                "unpack_from",
            }:
                return True
        if isinstance(child, ast.Subscript) and isinstance(child.slice, ast.Slice):
            return True
    return False


def _functions(tree: ast.Module) -> Iterable[tuple[ast.FunctionDef | ast.AsyncFunctionDef, str]]:
    def visit(
        statements: list[ast.stmt], parents: tuple[str, ...]
    ) -> Iterable[tuple[ast.FunctionDef | ast.AsyncFunctionDef, str]]:
        for statement in statements:
            if isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef)):
                qualified = ".".join((*parents, statement.name))
                yield statement, qualified
                yield from visit(statement.body, (*parents, statement.name))
            elif isinstance(statement, ast.ClassDef):
                yield from visit(statement.body, (*parents, statement.name))
            else:
                for child in ast.iter_child_nodes(statement):
                    if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)):
                        qualified = ".".join((*parents, child.name))
                        yield child, qualified
                        yield from visit(child.body, (*parents, child.name))

    yield from visit(tree.body, ())


def analyze_source(source: str, filename: str = "<string>") -> dict[str, object]:
    """Analyze parser-like functions and return deterministic findings."""
    tree = ast.parse(source, filename=filename)
    findings: list[dict[str, object]] = []
    for function, qualified_name in _functions(tree):
        if _is_parser_function(function):
            findings.extend(_FunctionAnalyzer(function, qualified_name).analyze())
    findings.sort(
        key=lambda finding: (
            int(finding["line"]),
            int(finding["column"]),
            str(finding["function"]),
            str(finding["sink"]),
            str(finding["expression"]),
        )
    )
    for finding in findings:
        finding["file"] = filename
    return {"file": filename, "findings": findings}
