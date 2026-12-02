# ruff: noqa: F821


def fetch(item: int, timeout: int = 10, retries: int = 2) -> int | str:
    return item


def make() -> int | str:
    return 1


def widen(value: int | str) -> int | str:
    return value


def dynamic(value: list[factory()]) -> int:
    return 1


class Client:
    def send(self, value: int | None = None) -> str:
        return str(value)
