from typing import overload


@overload
def parse(value: int) -> int: ...


def parse(value: int) -> object:
    return value


def convert(value: str, radix: int = 16) -> str:
    return str(value)
