# ruff: noqa: F821
def fetch(item: int, retries: int) -> int | str:
    return item


def make() -> int:
    return 1


def widen(value: int | str | bytes) -> int | str:
    return value


def dynamic(value: list[factory()]) -> int:
    return 1


class Client:
    def send(self, value: int | None = None) -> str:
        return str(value)
