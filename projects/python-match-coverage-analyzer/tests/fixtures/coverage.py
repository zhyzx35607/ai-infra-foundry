from enum import Enum


class State(Enum):
    READY = "ready"
    DONE = "done"


def classify(state: State, value):
    match state:
        case State.READY:
            pass
        case State.READY:
            pass
    match value:
        case {"kind": ["text", payload]} if payload:
            pass
        case {"kind": "number"}:
            pass
