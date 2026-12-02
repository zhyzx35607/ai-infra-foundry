"""Instruction decoding and deterministic control-flow/stack analysis."""

from collections import deque
from typing import Any

from .opcodes import PROFILES
from .parser import AuditError, MAX_INSTRUCTIONS, Program


def analyze(program: Program) -> dict[str, Any]:
    profile = PROFILES.get(program.version)
    if profile is None:
        raise AuditError(f"unsupported version profile {program.version}")
    code = program.code
    if len(code) % 2:
        raise AuditError("truncated stream: opcode operand pair is incomplete")
    if len(code) // 2 > MAX_INSTRUCTIONS:
        raise AuditError("instruction count limit exceeded")
    instructions: list[dict[str, Any]] = []
    boundaries = set(range(0, len(code), 2))
    for offset in range(0, len(code), 2):
        op, arg = code[offset], code[offset + 1]
        spec = profile.get(op)
        if spec is None:
            raise AuditError(f"unsupported opcode {op} at offset {offset} for Python {program.version}")
        if spec.name == "LOAD_CONST" and arg >= len(program.constants):
            raise AuditError(f"constant index {arg} out of range at offset {offset}")
        target = None
        if spec.jump:
            if spec.jump == "absolute":
                target = arg
            elif spec.jump == "relative":
                target = offset + 2 + arg * 2
            else:
                target = offset + 2 - arg * 2
            if target not in boundaries:
                raise AuditError(f"invalid jump target {target} at offset {offset}")
        instructions.append({"offset": offset, "opcode": spec.name, "argument": arg,
                             "size": 2, "stack_effect": spec.effect, "jump_target": target})
    by_offset = {ins["offset"]: ins for ins in instructions}
    starts = {0} if instructions else set()
    for ins in instructions:
        target = ins["jump_target"]
        if target is not None:
            starts.add(target)
            following = ins["offset"] + ins["size"]
            if following in by_offset:
                starts.add(following)
        elif ins["opcode"] in {"RETURN_VALUE"}:
            following = ins["offset"] + ins["size"]
            if following in by_offset:
                starts.add(following)
    sorted_starts = sorted(starts)
    blocks = []
    for i, start in enumerate(sorted_starts):
        end = sorted_starts[i + 1] if i + 1 < len(sorted_starts) else len(code)
        body = [ins for ins in instructions if start <= ins["offset"] < end]
        if body:
            blocks.append({"start": start, "end": end, "instructions": [x["offset"] for x in body]})
    block_for = {offset: block["start"] for block in blocks for offset in block["instructions"]}
    successors: dict[int, list[int]] = {}
    for block in blocks:
        body = [by_offset[x] for x in block["instructions"]]
        last = body[-1]
        next_start = block["end"] if block["end"] in {b["start"] for b in blocks} else None
        edges = []
        if last["jump_target"] is not None:
            edges.append(block_for[last["jump_target"]])
            if last["opcode"] not in {"JUMP_ABSOLUTE", "JUMP_FORWARD", "JUMP_BACKWARD"} and next_start is not None:
                edges.append(next_start)
        elif last["opcode"] != "RETURN_VALUE" and next_start is not None:
            edges.append(next_start)
        successors[block["start"]] = sorted(set(edges))
    depths: dict[int, int] = {}
    diagnostics: list[dict[str, Any]] = []
    if blocks:
        depths[blocks[0]["start"]] = 0
        queue = deque([blocks[0]["start"]])
        while queue:
            start = queue.popleft()
            body = [by_offset[x] for x in next(b for b in blocks if b["start"] == start)["instructions"]]
            depth = depths[start]
            for ins in body:
                depth += ins["stack_effect"]
                if depth < 0:
                    diagnostics.append({"kind": "stack_underflow", "offset": ins["offset"], "depth": depth})
                    depth = 0
            for dest in successors[start]:
                if dest not in depths:
                    depths[dest] = depth
                    queue.append(dest)
                elif depths[dest] != depth:
                    diagnostics.append({"kind": "stack_depth_mismatch", "block": dest,
                                        "existing": depths[dest], "incoming": depth})
    for block in blocks:
        block["successors"] = successors[block["start"]]
        block["entry_stack_depth"] = depths.get(block["start"])
    return {"version": program.version, "instructions": instructions, "blocks": blocks,
            "diagnostics": diagnostics}
