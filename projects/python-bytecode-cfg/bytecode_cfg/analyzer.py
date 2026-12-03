"""Control-flow and operand-stack analysis for CPython code objects."""

from __future__ import annotations

import dis
from collections import deque
from dataclasses import dataclass
from types import CodeType
from typing import Any

from bytecode_cfg.decoder import DecodedCode, ExceptionEntry, Instruction, decode_code


@dataclass(frozen=True, slots=True)
class _Block:
    index: int
    instructions: tuple[Instruction, ...]
    start: int
    end: int

    @property
    def identifier(self) -> str:
        return f"b{self.index:04d}"


@dataclass(frozen=True, slots=True)
class _Edge:
    source: int
    target: int
    kind: str
    stack_depth: int | None = None
    entry: ExceptionEntry | None = None


@dataclass(frozen=True, slots=True)
class _DepthRange:
    """An interval whose None bounds represent negative or positive infinity."""

    minimum: int | None
    maximum: int | None

    def shifted(self, amount: int) -> _DepthRange:
        minimum = None if self.minimum is None else self.minimum + amount
        maximum = None if self.maximum is None else self.maximum + amount
        return _DepthRange(minimum, maximum)

    def union(self, other: _DepthRange) -> _DepthRange:
        if self.minimum is None or other.minimum is None:
            minimum = None
        else:
            minimum = min(self.minimum, other.minimum)
        if self.maximum is None or other.maximum is None:
            maximum = None
        else:
            maximum = max(self.maximum, other.maximum)
        return _DepthRange(minimum, maximum)

    def as_json(self) -> dict[str, int | None]:
        return {"min": self.minimum, "max": self.maximum}


def _is_unconditional_jump(instruction: Instruction) -> bool:
    return instruction.opname.startswith("JUMP") and "IF" not in instruction.opname


def _is_terminal(instruction: Instruction) -> bool:
    return instruction.opname in {
        "RETURN_VALUE",
        "RETURN_CONST",
        "RAISE_VARARGS",
        "RERAISE",
        "INTERPRETER_EXIT",
    }


def _is_control_transfer(instruction: Instruction) -> bool:
    return instruction.jump_target is not None or _is_terminal(instruction)


def _block_layout(decoded: DecodedCode, code_size: int) -> tuple[_Block, ...]:
    instructions = decoded.instructions
    if not instructions:
        return ()

    offsets = {instruction.offset for instruction in instructions}
    boundaries = {instructions[0].offset}
    for index, instruction in enumerate(instructions):
        if instruction.jump_target in offsets:
            boundaries.add(instruction.jump_target)
        if _is_control_transfer(instruction) and index + 1 < len(instructions):
            boundaries.add(instructions[index + 1].offset)

    for entry in decoded.exception_entries:
        if entry.start in offsets:
            boundaries.add(entry.start)
        if entry.end in offsets:
            boundaries.add(entry.end)
        if entry.target in offsets:
            boundaries.add(entry.target)

    ordered = sorted(boundaries)
    blocks: list[_Block] = []
    current: list[Instruction] = []
    block_start = ordered[0]
    boundary_set = set(ordered[1:])
    for instruction in instructions:
        if current and instruction.offset in boundary_set:
            blocks.append(_Block(len(blocks), tuple(current), block_start, instruction.offset))
            current = []
            block_start = instruction.offset
        current.append(instruction)

    if current:
        blocks.append(_Block(len(blocks), tuple(current), block_start, code_size))
    return tuple(blocks)


def _build_edges(
    blocks: tuple[_Block, ...], decoded: DecodedCode
) -> tuple[_Edge, ...]:
    if not blocks:
        return ()

    block_at = {block.start: block.index for block in blocks}
    edges: list[_Edge] = []
    for block in blocks:
        final = block.instructions[-1]
        next_index = block.index + 1 if block.index + 1 < len(blocks) else None
        if final.jump_target is not None:
            target_index = block_at.get(final.jump_target)
            if target_index is not None:
                edges.append(_Edge(block.index, target_index, "jump"))
            if not _is_unconditional_jump(final) and next_index is not None:
                edges.append(_Edge(block.index, next_index, "fallthrough"))
        elif not _is_terminal(final) and next_index is not None:
            edges.append(_Edge(block.index, next_index, "fallthrough"))

        for entry in decoded.exception_entries:
            if block.start < entry.end and block.end > entry.start:
                target_index = block_at.get(entry.target)
                if target_index is not None:
                    edges.append(
                        _Edge(
                            block.index,
                            target_index,
                            "exception",
                            entry.depth + 1 + int(entry.lasti),
                            entry,
                        )
                    )

    unique: dict[tuple[int, int, str, int | None, ExceptionEntry | None], _Edge] = {}
    for edge in edges:
        unique[(edge.source, edge.target, edge.kind, edge.stack_depth, edge.entry)] = edge
    return tuple(unique.values())


def _stack_effect(instruction: Instruction, *, jump: bool | None = None) -> int:
    opcode = dis.opmap.get(instruction.opname)
    if opcode is None:
        raise ValueError(f"opcode {instruction.opname} is unavailable in this interpreter")
    if jump is None:
        if instruction.arg is None:
            return dis.stack_effect(opcode)
        return dis.stack_effect(opcode, instruction.arg)
    if instruction.arg is None:
        return dis.stack_effect(opcode, jump=jump)
    return dis.stack_effect(opcode, instruction.arg, jump=jump)


def _effect_before_final(block: _Block) -> int:
    return sum(_stack_effect(instruction) for instruction in block.instructions[:-1])


def _transition_effects(block: _Block) -> tuple[tuple[str, int], ...]:
    final = block.instructions[-1]
    prefix = _effect_before_final(block)
    if final.jump_target is None:
        if _is_terminal(final):
            return (("terminal", prefix + _stack_effect(final)),)
        return (("fallthrough", prefix + _stack_effect(final)),)

    jump_effect = prefix + _stack_effect(final, jump=True)
    if _is_unconditional_jump(final):
        return (("jump", jump_effect),)
    fallthrough_effect = prefix + _stack_effect(final, jump=False)
    return (("jump", jump_effect), ("fallthrough", fallthrough_effect))


def _minimum_relative_depth(block: _Block) -> tuple[int, int]:
    """Return the lowest cumulative depth change and instruction offset."""

    depth = 0
    minimum = 0
    minimum_offset = block.start
    for instruction in block.instructions[:-1]:
        depth += _stack_effect(instruction)
        if depth < minimum:
            minimum = depth
            minimum_offset = instruction.offset

    final = block.instructions[-1]
    final_effects: tuple[int, ...]
    if final.jump_target is None:
        final_effects = (_stack_effect(final),)
    elif _is_unconditional_jump(final):
        final_effects = (_stack_effect(final, jump=True),)
    else:
        final_effects = (
            _stack_effect(final, jump=True),
            _stack_effect(final, jump=False),
        )
    for effect in final_effects:
        candidate = depth + effect
        if candidate < minimum:
            minimum = candidate
            minimum_offset = final.offset
    return minimum, minimum_offset


def _widen_join(
    old: _DepthRange,
    incoming: _DepthRange,
    minimum_changes: int,
    maximum_changes: int,
) -> tuple[_DepthRange, int, int]:
    joined = old.union(incoming)
    if joined.minimum != old.minimum and old.minimum is not None:
        minimum_changes += 1
        if minimum_changes > 2:
            joined = _DepthRange(None, joined.maximum)
    if joined.maximum != old.maximum and old.maximum is not None:
        maximum_changes += 1
        if maximum_changes > 2:
            joined = _DepthRange(joined.minimum, None)
    return joined, minimum_changes, maximum_changes


def _analyze_decoded(
    code: CodeType, decoded: DecodedCode, code_path: tuple[str, ...]
) -> dict[str, Any]:
    blocks = _block_layout(decoded, len(code.co_code))
    edges = _build_edges(blocks, decoded)
    outgoing: dict[int, list[_Edge]] = {block.index: [] for block in blocks}
    for edge in edges:
        outgoing[edge.source].append(edge)

    input_depths: dict[int, _DepthRange] = {}
    output_depths: dict[int, _DepthRange] = {}
    effect_ranges: dict[int, _DepthRange] = {}
    minimum_changes = {block.index: 0 for block in blocks}
    maximum_changes = {block.index: 0 for block in blocks}
    diagnostics: list[dict[str, Any]] = []
    diagnostic_keys: set[tuple[str, int, int | None]] = set()
    unsupported = set(decoded.unsupported_opcodes)
    unsupported_offsets: set[int] = set()

    def diagnostic(kind: str, block_index: int, offset: int | None, message: str) -> None:
        key = (kind, block_index, offset)
        if key not in diagnostic_keys:
            diagnostic_keys.add(key)
            diagnostics.append(
                {
                    "kind": kind,
                    "block": blocks[block_index].identifier,
                    "offset": offset,
                    "message": message,
                }
            )

    valid_block_starts = {block.start for block in blocks}
    for block in blocks:
        for instruction in block.instructions:
            try:
                _stack_effect(instruction)
                if instruction.jump_target is not None:
                    _stack_effect(instruction, jump=True)
                    _stack_effect(instruction, jump=False)
            except (KeyError, ValueError, TypeError) as error:
                unsupported.add(instruction.opname)
                unsupported_offsets.add(instruction.offset)
                diagnostic(
                    "unsupported-opcode",
                    block.index,
                    instruction.offset,
                    f"cannot compute stack effect for {instruction.opname}: {error}",
                )

        final = block.instructions[-1]
        if final.jump_target is not None and final.jump_target not in valid_block_starts:
            diagnostic(
                "invalid-jump-target",
                block.index,
                final.offset,
                f"jump target {final.jump_target} is not an instruction boundary",
            )
        if (
            block.index == len(blocks) - 1
            and not _is_terminal(final)
            and not _is_unconditional_jump(final)
        ):
            diagnostic(
                "invalid-fallthrough",
                block.index,
                final.offset,
                "control flow falls beyond the final instruction",
            )

    if blocks and decoded.supported:
        input_depths[0] = _DepthRange(0, 0)
        pending = deque([0])
        queued = {0}

        def propagate(edge: _Edge, propagated: _DepthRange) -> None:
            prior = input_depths.get(edge.target)
            if prior is None:
                input_depths[edge.target] = propagated
                changed = True
            else:
                joined, min_changes, max_changes = _widen_join(
                    prior,
                    propagated,
                    minimum_changes[edge.target],
                    maximum_changes[edge.target],
                )
                minimum_changes[edge.target] = min_changes
                maximum_changes[edge.target] = max_changes
                changed = joined != prior
                if prior != propagated:
                    diagnostic(
                        "stack-depth-join",
                        edge.target,
                        blocks[edge.target].start,
                        "control-flow paths reach this block with different stack depths",
                    )
                input_depths[edge.target] = joined
            if changed and edge.target not in queued:
                pending.append(edge.target)
                queued.add(edge.target)

        while pending:
            block_index = pending.popleft()
            queued.discard(block_index)
            block = blocks[block_index]
            incoming = input_depths[block_index]
            if any(item.offset in unsupported_offsets for item in block.instructions):
                for edge in outgoing[block_index]:
                    if edge.kind == "exception":
                        propagate(edge, _DepthRange(edge.stack_depth, edge.stack_depth))
                continue
            try:
                prefix_effect = _effect_before_final(block)
                transition_effects = _transition_effects(block)
                minimum_relative_depth, underflow_offset = _minimum_relative_depth(block)
            except (KeyError, ValueError, TypeError) as error:
                instruction = block.instructions[-1]
                unsupported.add(instruction.opname)
                diagnostic(
                    "unsupported-opcode",
                    block_index,
                    instruction.offset,
                    f"cannot compute stack effect for {instruction.opname}: {error}",
                )
                continue

            transition_by_kind = dict(transition_effects)
            prefix_depth = incoming.shifted(prefix_effect)
            path_depths: list[_DepthRange] = []
            effect_values: list[int] = []
            for edge in outgoing[block_index]:
                if edge.kind == "exception":
                    propagated = _DepthRange(edge.stack_depth, edge.stack_depth)
                else:
                    effect = transition_by_kind.get(edge.kind)
                    if effect is None:
                        continue
                    propagated = prefix_depth.shifted(effect - prefix_effect)
                    path_depths.append(propagated)
                    effect_values.append(effect)

                propagate(edge, propagated)

            if path_depths:
                output = path_depths[0]
                for path_depth in path_depths[1:]:
                    output = output.union(path_depth)
                output_depths[block_index] = output
                effect_ranges[block_index] = _DepthRange(min(effect_values), max(effect_values))
            elif transition_effects and _is_terminal(block.instructions[-1]):
                effect = transition_effects[-1][1]
                output_depths[block_index] = incoming.shifted(effect)
                effect_ranges[block_index] = _DepthRange(effect, effect)

            if incoming.minimum is None or incoming.minimum + minimum_relative_depth < 0:
                diagnostic(
                    "stack-underflow",
                    block_index,
                    underflow_offset,
                    "an instruction may consume more values than the operand stack contains",
                )
            if any(value is None for value in (incoming.minimum, incoming.maximum)):
                diagnostic(
                    "unbounded-stack-depth",
                    block_index,
                    block.start,
                    "loop or join makes the operand-stack depth unbounded",
                )

            outgoing_depth = output_depths.get(block_index)
            if (
                outgoing_depth is not None
                and outgoing_depth.maximum is not None
                and outgoing_depth.maximum > code.co_stacksize
            ):
                diagnostic(
                    "stack-size-overflow",
                    block_index,
                    block.instructions[-1].offset,
                    f"inferred stack depth exceeds co_stacksize ({code.co_stacksize})",
                )

    block_reports: list[dict[str, Any]] = []
    for block in blocks:
        block_reports.append(
            {
                "id": block.identifier,
                "start_offset": block.start,
                "end_offset": block.end,
                "instruction_offsets": [item.offset for item in block.instructions],
                "stack_depth_in": (
                    input_depths[block.index].as_json()
                    if block.index in input_depths
                    else None
                ),
                "stack_depth_out": (
                    output_depths[block.index].as_json()
                    if block.index in output_depths
                    else None
                ),
                "stack_effect": (
                    effect_ranges[block.index].as_json()
                    if block.index in effect_ranges
                    else None
                ),
            }
        )

    edge_reports = [
        {
            "source": blocks[edge.source].identifier,
            "target": blocks[edge.target].identifier,
            "kind": edge.kind,
            **(
                {"stack_depth": {"min": edge.stack_depth, "max": edge.stack_depth}}
                if edge.stack_depth is not None
                else {}
            ),
            **(
                {
                    "protected_range": [edge.entry.start, edge.entry.end],
                    "exception_target": edge.entry.target,
                }
                if edge.entry is not None
                else {}
            ),
        }
        for edge in edges
    ]
    diagnostics.sort(
        key=lambda item: (
            item["block"],
            item["offset"] if item["offset"] is not None else -1,
            item["kind"],
        )
    )
    return {
        "code": {
            "name": decoded.name,
            "qualname": decoded.qualname,
            "filename": decoded.filename,
            "firstlineno": decoded.firstlineno,
            "python_version": decoded.python_version,
            "implementation": decoded.implementation,
            "code_path": list(code_path),
        },
        "supported": decoded.supported,
        "support_reason": decoded.support_reason,
        "analyzed": decoded.supported and not unsupported,
        "instructions": _instruction_records(decoded),
        "blocks": block_reports,
        "edges": edge_reports,
        "diagnostics": diagnostics,
        "unsupported_opcodes": sorted(unsupported),
    }


def analyze_code(
    code: CodeType, *, code_path: tuple[str, ...] = ()
) -> dict[str, Any]:
    """Analyze one code object without executing it.

    Conditional branches use the active interpreter's jump-specific stack
    effects. Exception edges enter handlers at the stack depth recorded by
    the code object's exception table. Positive or negative stack growth in
    loops is widened to an unbounded interval so malformed code cannot keep
    the worklist running indefinitely.
    """

    decoded = decode_code(code)
    return _analyze_decoded(code, decoded, code_path)


def analyze_decoded(
    code: CodeType, decoded: DecodedCode, *, code_path: tuple[str, ...] = ()
) -> dict[str, Any]:
    """Analyze previously decoded instructions, useful for version adapters."""

    return _analyze_decoded(code, decoded, code_path)


def _instruction_records(decoded: DecodedCode) -> list[dict[str, Any]]:
    return [
        {
            "offset": instruction.offset,
            "opname": instruction.opname,
            "arg": instruction.arg,
            "argrepr": instruction.argrepr,
            "starts_line": instruction.starts_line,
            "is_jump_target": instruction.is_jump_target,
            "jump_target": instruction.jump_target,
        }
        for instruction in decoded.instructions
    ]
