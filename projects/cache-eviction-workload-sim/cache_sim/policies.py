"""Admission and eviction policies used by the simulator."""

from collections import OrderedDict
from dataclasses import dataclass
from typing import Protocol

from .model import TraceEvent


@dataclass(slots=True)
class Entry:
    size_bytes: int
    expires_at: int | None
    frequency: int = 1


class Policy(Protocol):
    name: str
    entries: dict[str, Entry]

    def access(self, event: TraceEvent) -> bool: ...

    def evict_one(self) -> tuple[str, Entry]: ...

    def insert(self, key: str, entry: Entry) -> None: ...

    def remove(self, key: str) -> Entry: ...


class BasePolicy:
    name = "base"

    def __init__(self) -> None:
        self.entries: dict[str, Entry] = {}

    def touch(self, key: str) -> None:
        pass

    def access(self, event: TraceEvent) -> bool:
        entry = self.entries.get(event.key)
        if entry is not None:
            entry.frequency += 1
            self.touch(event.key)
            return True
        return False


class LRU(BasePolicy):
    name = "lru"

    def __init__(self) -> None:
        super().__init__()
        self.order: OrderedDict[str, None] = OrderedDict()

    def touch(self, key: str) -> None:
        self.order.move_to_end(key)

    def insert(self, key: str, entry: Entry) -> None:
        self.entries[key] = entry
        self.order[key] = None

    def remove(self, key: str) -> Entry:
        entry = self.entries.pop(key)
        del self.order[key]
        return entry

    def evict_one(self) -> tuple[str, Entry]:
        key, _ = self.order.popitem(last=False)
        return key, self.entries.pop(key)


class LFU(LRU):
    name = "lfu"

    def evict_one(self) -> tuple[str, Entry]:
        # Stable tie-break by recency, oldest among equally frequent entries.
        key = min(self.order, key=lambda item: self.entries[item].frequency)
        return key, self.remove(key)


class SegmentedLRU(BasePolicy):
    name = "slru"

    def __init__(self, protected_ratio: float = 0.8) -> None:
        super().__init__()
        if not 0.0 < protected_ratio < 1.0:
            raise ValueError("protected_ratio must be between zero and one")
        self.protected_ratio = protected_ratio
        self.probation: OrderedDict[str, None] = OrderedDict()
        self.protected: OrderedDict[str, None] = OrderedDict()
        self.protected_bytes = 0

    def touch(self, key: str) -> None:
        if key in self.probation:
            del self.probation[key]
            self.protected[key] = None
            self.protected_bytes += self.entries[key].size_bytes
        else:
            self.protected.move_to_end(key)

    def insert(self, key: str, entry: Entry) -> None:
        self.entries[key] = entry
        self.probation[key] = None

    def remove(self, key: str) -> Entry:
        entry = self.entries.pop(key)
        self.probation.pop(key, None)
        if key in self.protected:
            del self.protected[key]
            self.protected_bytes -= entry.size_bytes
        return entry

    def rebalance(self, protected_capacity: int) -> None:
        while self.protected and self.protected_bytes > protected_capacity:
            key, _ = self.protected.popitem(last=False)
            self.probation[key] = None
            self.protected_bytes -= self.entries[key].size_bytes

    def evict_one(self) -> tuple[str, Entry]:
        segment = self.probation if self.probation else self.protected
        key, _ = segment.popitem(last=False)
        entry = self.entries.pop(key)
        if segment is self.protected:
            self.protected_bytes -= entry.size_bytes
        return key, entry


def create_policy(name: str) -> Policy:
    policies = {"lru": LRU, "lfu": LFU, "slru": SegmentedLRU}
    try:
        return policies[name]()
    except KeyError as error:
        raise ValueError(f"unknown policy {name!r}") from error
