"""Model-independent speculative decoding acceptance primitives."""

from .controller import ControllerConfig, DraftLengthController
from .runtime import ProtocolError, decode_record, residual_log_weights

__all__ = [
    "ControllerConfig",
    "DraftLengthController",
    "ProtocolError",
    "decode_record",
    "residual_log_weights",
]
