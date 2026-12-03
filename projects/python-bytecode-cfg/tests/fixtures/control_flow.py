"""Bytecode-analysis fixtures with distinct flow and nested code objects."""


def loop_and_branch(value: int) -> int:
    result = 0
    while value > 0:
        if value & 1:
            result += value
        else:
            result -= value
        value -= 1
    return result


def exception_handler(divisor: int) -> int:
    try:
        return 12 // divisor
    except ZeroDivisionError:
        return -1


def outer(offset: int):
    def nested(value: int) -> int:
        return value + offset

    return nested
