"""Small explicit opcode profiles for the documented synthetic format.

The format stores one-byte opcode numbers followed by one-byte operands. It
models the stable subset needed for control-flow demonstrations, not CPython's
complete, evolving opcode table.
"""

from dataclasses import dataclass


@dataclass(frozen=True)
class Opcode:
    name: str
    effect: int
    jump: str | None = None
    terminal: bool = False


PROFILES: dict[str, dict[int, Opcode]] = {
    "3.10": {
        0: Opcode("NOP", 0), 1: Opcode("LOAD_CONST", 1),
        2: Opcode("POP_TOP", -1), 3: Opcode("JUMP_ABSOLUTE", 0, "absolute"),
        4: Opcode("POP_JUMP_IF_FALSE", -1, "absolute"),
        5: Opcode("RETURN_VALUE", -1, terminal=True),
        6: Opcode("JUMP_IF_FALSE_OR_POP", 0, "absolute"),
    },
    "3.11": {
        0: Opcode("CACHE", 0), 1: Opcode("RESUME", 0),
        2: Opcode("LOAD_CONST", 1), 3: Opcode("POP_TOP", -1),
        4: Opcode("JUMP_FORWARD", 0, "relative"),
        5: Opcode("POP_JUMP_FORWARD_IF_FALSE", -1, "relative"),
        6: Opcode("RETURN_VALUE", -1, terminal=True),
        7: Opcode("JUMP_BACKWARD", 0, "backward"),
        8: Opcode("JUMP_IF_FALSE_OR_POP", 0, "relative"),
    },
}
