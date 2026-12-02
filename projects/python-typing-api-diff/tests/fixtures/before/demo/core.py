from typing import overload


@overload
def parse(value: int) -> int: ...


@overload
def parse(value: str) -> str: ...


def parse(value: int | str) -> int | str:
    return value


def convert(value: int, radix: int = 10) -> str:
    return str(value)
