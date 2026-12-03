"""Small NumPy operator chain with explicit vector-Jacobian products.

Activation indices are stable node identities: index 0 is the model input and
operator ``i`` produces activation ``i + 1``.  A residual-add operator adds its
sequential input to the activation identified by ``skip``.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Iterable, Sequence

import numpy as np


Array = np.ndarray


@dataclass(frozen=True, init=False)
class Op:
    """One supported operation.

    Affine weights use ``(input_features, output_features)`` layout and an
    optional one-dimensional bias.  ``W``/``b`` are the canonical parameter
    names; ``weight``/``bias`` aliases are accepted for convenience.
    """

    kind: str
    W: Array | None
    b: Array | None
    skip: int | None

    def __init__(
        self,
        kind: str,
        W: Array | None = None,
        b: Array | None = None,
        skip: int | None = None,
        *,
        weight: Array | None = None,
        bias: Array | None = None,
    ) -> None:
        if W is not None and weight is not None:
            raise ValueError("provide either W or weight, not both")
        if b is not None and bias is not None:
            raise ValueError("provide either b or bias, not both")
        object.__setattr__(self, "kind", kind)
        object.__setattr__(self, "W", _parameter_array(W if W is not None else weight, "W"))
        object.__setattr__(self, "b", _parameter_array(b if b is not None else bias, "b"))
        object.__setattr__(self, "skip", skip)
        self._validate()

    @property
    def weight(self) -> Array | None:
        return self.W

    @property
    def bias(self) -> Array | None:
        return self.b

    def _validate(self) -> None:
        if self.kind not in {"affine", "tanh", "relu", "residual_add"}:
            raise ValueError(f"unsupported operation kind: {self.kind!r}")
        if self.kind == "affine":
            if self.W is None or self.W.ndim != 2:
                raise ValueError("affine requires a rank-2 W matrix")
            if self.b is not None and self.b.shape != (self.W.shape[1],):
                raise ValueError("affine bias must have shape (output_features,)")
            if self.skip is not None:
                raise ValueError("affine does not accept a skip index")
        elif self.kind == "residual_add":
            if self.W is not None or self.b is not None:
                raise ValueError("residual_add has no parameters")
            if not isinstance(self.skip, (int, np.integer)) or isinstance(self.skip, bool):
                raise ValueError("residual_add requires an integer skip index")
            if self.skip < 0:
                raise ValueError("residual_add skip index must be non-negative")
        else:
            if self.W is not None or self.b is not None or self.skip is not None:
                raise ValueError(f"{self.kind} does not accept parameters or a skip index")


def _parameter_array(value: Array | None, name: str) -> Array | None:
    if value is None:
        return None
    array = np.asarray(value)
    if array.dtype.kind != "f":
        raise ValueError(f"{name} must have a floating-point dtype")
    return array


def affine(W: Array, b: Array | None = None) -> Op:
    return Op("affine", W=W, b=b)


def tanh() -> Op:
    return Op("tanh")


def relu() -> Op:
    return Op("relu")


def residual_add(skip: int) -> Op:
    return Op("residual_add", skip=skip)


@dataclass(frozen=True)
class Chain:
    """An ordered sequence of operators and their activation-node topology."""

    ops: tuple[Op, ...]

    def __init__(self, ops: Iterable[Op]):
        frozen_ops = tuple(ops)
        if any(not isinstance(op, Op) for op in frozen_ops):
            raise TypeError("Chain ops must all be Op instances")
        for op_index, op in enumerate(frozen_ops):
            if op.kind == "residual_add" and op.skip >= op_index + 1:
                # At operator op_index, input node op_index is current and node
                # op_index + 1 is the output being computed. A skip may point
                # to the current input, but never to this or a future output.
                raise ValueError(
                    f"residual_add at operator {op_index} cannot skip to node {op.skip}"
                )
        object.__setattr__(self, "ops", frozen_ops)

    def __len__(self) -> int:
        return len(self.ops)


def forward_op(op: Op, x: Array, activations: Sequence[Array]) -> Array:
    """Apply an op to the current sequential input.

    ``activations`` contains every already-computed node, including ``x`` as
    its last entry.  This allows residual references to remain valid when an
    activation is recomputed later by the scheduler.
    """

    x = np.asarray(x)
    if not activations:
        raise ValueError("activations must include the current input x")
    if not np.shares_memory(np.asarray(activations[-1]), x) and not np.array_equal(
        activations[-1], x
    ):
        raise ValueError("x must be the last activation in activations")
    if op.kind == "affine":
        if x.ndim < 1 or x.shape[-1] != op.W.shape[0]:
            raise ValueError(
                f"affine expected last input dimension {op.W.shape[0]}, got {x.shape}"
            )
        y = np.matmul(x, op.W)
        return y if op.b is None else y + op.b
    if op.kind == "tanh":
        return np.tanh(x)
    if op.kind == "relu":
        return np.maximum(x, 0)
    if op.kind == "residual_add":
        if op.skip >= len(activations):
            raise ValueError(
                f"residual_add skip {op.skip} is unavailable among {len(activations)} activations"
            )
        skip_value = np.asarray(activations[op.skip])
        if skip_value.shape != x.shape:
            raise ValueError(
                f"residual_add requires matching shapes, got {x.shape} and {skip_value.shape}"
            )
        return x + skip_value
    raise ValueError(f"unsupported operation kind: {op.kind!r}")


def vjp_op(
    op: Op,
    x: Array,
    y: Array,
    dy: Array,
    activations: Sequence[Array],
) -> tuple[Array, dict[str, Array], Array | None]:
    """Apply the explicit VJP for one operation.

    Returns the gradient for the sequential input, affine parameter gradients,
    and (only for residual-add) the gradient contribution for the skip input.
    """

    x, y, dy = np.asarray(x), np.asarray(y), np.asarray(dy)
    if y.shape != dy.shape:
        raise ValueError(f"upstream gradient shape {dy.shape} does not match output {y.shape}")
    if op.kind == "affine":
        if x.ndim < 1 or dy.shape[-1] != op.W.shape[1]:
            raise ValueError("affine VJP received incompatible input or output gradient")
        dx = np.matmul(dy, op.W.T)
        x2 = x.reshape((-1, x.shape[-1]))
        dy2 = dy.reshape((-1, dy.shape[-1]))
        grads = {"weight": np.matmul(x2.T, dy2)}
        if op.b is not None:
            grads["bias"] = np.sum(dy, axis=tuple(range(dy.ndim - 1))) if dy.ndim > 1 else dy.copy()
        return dx, grads, None
    if op.kind == "tanh":
        return dy * (1.0 - y * y), {}, None
    if op.kind == "relu":
        return dy * (x > 0), {}, None
    if op.kind == "residual_add":
        if op.skip >= len(activations):
            raise ValueError(f"residual_add skip {op.skip} is unavailable during backward")
        if np.asarray(activations[op.skip]).shape != x.shape:
            raise ValueError("residual_add VJP received incompatible skip shape")
        return dy, {}, dy.copy()
    raise ValueError(f"unsupported operation kind: {op.kind!r}")


def forward(chain: Chain, x: Array) -> list[Array]:
    """Compute all activations, retaining them for store-all/reference use."""

    activations = [np.asarray(x)]
    for op in chain.ops:
        current = activations[-1]
        activations.append(forward_op(op, current, activations))
    return activations


def backward(
    chain: Chain, activations: Sequence[Array], grad_output: Array
) -> tuple[Array, list[dict[str, Array]]]:
    """Backpropagate through a retained activation list."""

    if len(activations) != len(chain.ops) + 1:
        raise ValueError("activation list must contain input plus one value per operator")
    grad_output = np.asarray(grad_output)
    if grad_output.shape != np.asarray(activations[-1]).shape:
        raise ValueError("grad_output shape must match the final activation")
    dtype = np.result_type(
        grad_output.dtype,
        *(np.asarray(a).dtype for a in activations),
        *(op.W.dtype for op in chain.ops if op.W is not None),
    )
    node_grads = [np.zeros(np.asarray(a).shape, dtype=dtype) for a in activations]
    node_grads[-1] += grad_output
    parameter_grads: list[dict[str, Array]] = [{} for _ in chain.ops]

    for output_index in range(len(chain.ops), 0, -1):
        op_index = output_index - 1
        op = chain.ops[op_index]
        x = np.asarray(activations[op_index])
        y = np.asarray(activations[output_index])
        dx, grads, skip_grad = vjp_op(op, x, y, node_grads[output_index], activations)
        node_grads[op_index] += dx
        if skip_grad is not None:
            node_grads[op.skip] += skip_grad
        parameter_grads[op_index] = grads

    return node_grads[0], parameter_grads


def store_all(
    chain: Chain,
    x: Array,
    target: Array,
    learning_rate: float = 0.01,
) -> tuple[float, list[dict[str, Array]], Chain]:
    """Run a half-squared-error update using store-all backpropagation.

    Returns ``(objective, parameter_gradients, updated_chain)``. The objective
    is ``0.5 * sum((prediction - target) ** 2)`` and the update is plain SGD.
    """

    if not np.isfinite(learning_rate) or learning_rate < 0:
        raise ValueError("learning_rate must be finite and non-negative")
    activations = forward(chain, x)
    prediction = activations[-1]
    target = np.asarray(target)
    if target.shape != prediction.shape:
        raise ValueError(f"target shape {target.shape} does not match output {prediction.shape}")
    residual = prediction - target
    objective = float(0.5 * np.sum(residual * residual))
    _, parameter_grads = backward(chain, activations, residual)
    updated_ops: list[Op] = []
    for op, grads in zip(chain.ops, parameter_grads):
        if op.kind != "affine":
            updated_ops.append(op)
            continue
        updated_ops.append(
            Op(
                "affine",
                W=op.W - learning_rate * grads["weight"],
                b=None if op.b is None else op.b - learning_rate * grads["bias"],
            )
        )
    return objective, parameter_grads, Chain(updated_ops)


def store_all_backward(
    chain: Chain, activations: Sequence[Array], grad_output: Array
) -> tuple[Array, list[dict[str, Array]]]:
    """Named alias for the store-all backward reference."""

    return backward(chain, activations, grad_output)
