"""Budgeted recursive checkpointing for a sequential NumPy operator chain."""

from __future__ import annotations

from dataclasses import dataclass
import time
from typing import Any

import numpy as np

from .ops import Chain, Op, forward_op, vjp_op


class BudgetError(ValueError):
    """Raised when required live activations cannot fit the declared budget."""


@dataclass(frozen=True)
class ScheduleAction:
    """One action actually performed by the executor."""

    kind: str
    node: int | None = None
    interval: tuple[int, int] | None = None
    owner: str | None = None
    bytes: int = 0


@dataclass(frozen=True)
class ExecutionResult:
    loss: float
    gradients: dict[str, np.ndarray]
    updated_params: dict[str, np.ndarray]
    peak_saved_bytes: int
    recomputations: int
    elapsed_seconds: float
    budget_violations: int
    fixed_scratch_bytes: int
    schedule: tuple[ScheduleAction, ...]


class _ActivationStore:
    """Own saved activations and account each distinct array exactly once."""

    def __init__(self, budget_bytes: int, actions: list[ScheduleAction]):
        self.budget_bytes = budget_bytes
        self.actions = actions
        self.values: dict[int, np.ndarray] = {}
        self.owners: dict[int, set[str]] = {}
        self.used_bytes = 0
        self.peak_bytes = 0
        self.violations = 0

    def contains(self, node: int) -> bool:
        return node in self.values

    def get(self, node: int) -> np.ndarray:
        try:
            return self.values[node]
        except KeyError as exc:
            raise RuntimeError(f"activation node {node} is not currently owned") from exc

    def save(self, node: int, value: np.ndarray, owner: str, *, kind: str = "save") -> None:
        if node in self.values:
            self.owners[node].add(owner)
            self.actions.append(ScheduleAction(kind, node=node, owner=owner, bytes=0))
            return
        owned_value = np.asarray(value)
        nbytes = int(owned_value.nbytes)
        next_used = self.used_bytes + nbytes
        if next_used > self.budget_bytes:
            self.violations += 1
            raise BudgetError(
                "activation budget is infeasible: saving node "
                f"{node} needs {nbytes} bytes with {self.used_bytes} of "
                f"{self.budget_bytes} bytes already owned"
            )
        # Ownership transfers to the store. All producer operations return a
        # fresh ndarray, so this does not retain an extra unaccounted copy.
        self.values[node] = owned_value
        self.owners[node] = {owner}
        self.used_bytes = next_used
        self.peak_bytes = max(self.peak_bytes, self.used_bytes)
        self.actions.append(ScheduleAction(kind, node=node, owner=owner, bytes=nbytes))

    def release(self, node: int, owner: str) -> None:
        owners = self.owners.get(node)
        if owners is None or owner not in owners:
            raise RuntimeError(f"activation node {node} has no owner {owner!r}")
        owners.remove(owner)
        released_bytes = 0
        if not owners:
            released_bytes = int(self.values[node].nbytes)
            del self.values[node]
            del self.owners[node]
            self.used_bytes -= released_bytes
        self.actions.append(
            ScheduleAction("release", node=node, owner=owner, bytes=released_bytes)
        )


def _partial_activations(
    input_node: int,
    current: np.ndarray,
    op: Op,
    store: _ActivationStore,
    inputs: np.ndarray,
) -> list[np.ndarray | None]:
    """Build the sparse absolute-index view needed by a forward/VJP rule."""
    values: list[np.ndarray | None] = [None] * (input_node + 1)
    values[input_node] = current
    if op.kind == "residual_add":
        skip = int(op.skip)
        values[skip] = inputs if skip == 0 else store.get(skip)
    return values


def run_rematerialized(
    chain: Chain,
    inputs: np.ndarray,
    target: np.ndarray,
    budget_bytes: int,
    learning_rate: float = 1.0e-2,
) -> ExecutionResult:
    """Run half-squared-error SGD with bounded saved activations.

    The checkpoint tree recursively bisects operator intervals. A midpoint is
    retained only while its right interval is differentiated; if it does not
    fit, that interval replays forward prefixes one backward step at a time.
    Historical residual operands are kept for the full replay window and count
    against the same byte budget.
    """
    if not isinstance(budget_bytes, (int, np.integer)) or isinstance(budget_bytes, bool):
        raise TypeError("budget_bytes must be an integer")
    if budget_bytes < 0:
        raise ValueError("budget_bytes must be non-negative")
    if not np.isfinite(learning_rate) or learning_rate < 0:
        raise ValueError("learning_rate must be finite and non-negative")

    started = time.perf_counter()
    x0 = np.asarray(inputs)
    target_array = np.asarray(target)
    if x0.dtype.kind != "f":
        raise ValueError("inputs must have a floating-point dtype")

    actions: list[ScheduleAction] = []
    store = _ActivationStore(int(budget_bytes), actions)
    op_count = len(chain.ops)
    capture_nodes = {
        int(op.skip)
        for op in chain.ops
        if op.kind == "residual_add" and int(op.skip) != 0
    }

    # First pass streams one value at a time. Only residual operands with a
    # future consumer become persistent owned activations.
    node_shapes: list[tuple[int, ...]] = [x0.shape]
    node_dtypes: list[np.dtype[Any]] = [x0.dtype]
    node_nbytes: list[int] = [int(x0.nbytes)]
    current = x0
    for op_index, op in enumerate(chain.ops):
        view = _partial_activations(op_index, current, op, store, x0)
        current = forward_op(op, current, view)
        node_shapes.append(current.shape)
        node_dtypes.append(current.dtype)
        node_nbytes.append(int(current.nbytes))
        produced_node = op_index + 1
        if produced_node in capture_nodes:
            store.save(
                produced_node,
                current,
                owner=f"residual-dependency:{produced_node}",
            )
    if op_count:
        # The sparse view can retain the previous rolling value after the loop.
        del view

    prediction = current
    if target_array.shape != prediction.shape:
        raise ValueError(
            f"target shape {target_array.shape} does not match output {prediction.shape}"
        )
    residual = prediction - target_array
    loss = 0.5 * float(np.sum(residual * residual))

    grad_dtype = np.result_type(
        residual.dtype,
        *(op.W.dtype for op in chain.ops if op.W is not None),
        *(op.b.dtype for op in chain.ops if op.b is not None),
    )
    # The cotangent arena is fixed by the chain's known node shapes. It is
    # scratch, not a saved forward activation, and is reported separately.
    node_grads = [
        np.zeros(shape, dtype=grad_dtype) for shape in node_shapes
    ]
    node_grads[-1][...] = residual
    # The final prediction is needed only to form the objective and output
    # cotangent; it is not a checkpoint for backward execution.
    del prediction, current, residual
    per_op_grads: list[dict[str, np.ndarray]] = [{} for _ in chain.ops]
    recomputations = 0

    def activation(node: int) -> np.ndarray:
        return x0 if node == 0 else store.get(node)

    def replay_to(start_node: int, end_node: int) -> np.ndarray:
        """Recompute through ``end_node`` from an owned interval boundary."""
        nonlocal recomputations
        current_value = activation(start_node)
        for input_node in range(start_node, end_node):
            op = chain.ops[input_node]
            view = _partial_activations(input_node, current_value, op, store, x0)
            current_value = forward_op(op, current_value, view)
            recomputations += 1
            actions.append(
                ScheduleAction(
                    "recompute",
                    node=input_node + 1,
                    interval=(start_node, end_node),
                    bytes=int(current_value.nbytes),
                )
            )
        return current_value

    def differentiate_one(node: int, interval_start: int) -> None:
        """Differentiate op ``node - 1``; node is its output activation index."""
        nonlocal recomputations
        input_node = node - 1
        x_value = activation(input_node) if input_node == interval_start else replay_to(
            interval_start, input_node
        )
        if store.contains(node):
            y_value = store.get(node)
        else:
            op = chain.ops[input_node]
            view = _partial_activations(input_node, x_value, op, store, x0)
            y_value = forward_op(op, x_value, view)
            recomputations += 1
            actions.append(
                ScheduleAction(
                    "recompute", node=node, interval=(interval_start, node),
                    bytes=int(y_value.nbytes),
                )
            )
        op = chain.ops[input_node]
        view = _partial_activations(input_node, x_value, op, store, x0)
        dx, grads, skip_grad = vjp_op(op, x_value, y_value, node_grads[node], view)
        node_grads[input_node] += dx
        if skip_grad is not None:
            node_grads[int(op.skip)] += skip_grad
        per_op_grads[input_node] = grads
        actions.append(ScheduleAction("backward", node=node, interval=(interval_start, node)))

    def backward_interval(lo: int, hi: int) -> None:
        """Backpropagate an activation interval with recursive splitting."""
        if hi <= lo:
            return
        if hi - lo == 1:
            differentiate_one(hi, lo)
            return

        midpoint = (lo + hi) // 2
        midpoint_bytes = node_nbytes[midpoint]
        owner = f"split:{lo}:{midpoint}:{hi}"
        already_owned = store.contains(midpoint)
        fits = already_owned or store.used_bytes + midpoint_bytes <= budget_bytes
        if not fits:
            # A no-checkpoint interval remains executable under any budget:
            # each backward step replays the prefix from the interval start.
            for node in range(hi, lo, -1):
                differentiate_one(node, lo)
            return

        midpoint_value = replay_to(lo, midpoint)
        store.save(midpoint, midpoint_value, owner, kind="save")
        # Transfer the last local reference so release() really frees the
        # checkpoint before the left interval starts.
        del midpoint_value
        backward_interval(midpoint, hi)
        store.release(midpoint, owner)
        backward_interval(lo, midpoint)

    if op_count:
        backward_interval(0, op_count)

    gradients: dict[str, np.ndarray] = {}
    updates: dict[str, np.ndarray] = {}
    for op_index, (op, grads) in enumerate(zip(chain.ops, per_op_grads)):
        if op.W is not None:
            key = f"op{op_index}.weight"
            gradients[key] = grads["weight"]
            updates[key] = op.W - learning_rate * grads["weight"]
        if op.b is not None:
            key = f"op{op_index}.bias"
            gradients[key] = grads["bias"]
            updates[key] = op.b - learning_rate * grads["bias"]

    # Residual operands have no remaining replay consumers after the complete
    # backward traversal; release their explicit ownership now.
    for node in sorted(capture_nodes):
        store.release(node, f"residual-dependency:{node}")
    if store.used_bytes != 0:
        raise RuntimeError(f"activation ownership leak: {store.used_bytes} saved bytes remain")

    adjoint_elements = sum(
        int(np.prod(shape, dtype=np.int64)) for shape in node_shapes
    )
    max_adjoint_elements = max(
        (int(np.prod(shape, dtype=np.int64)) for shape in node_shapes), default=0
    )
    fixed_scratch_bytes = (
        adjoint_elements + max_adjoint_elements
    ) * np.dtype(grad_dtype).itemsize + 2 * max(node_nbytes, default=0)
    return ExecutionResult(
        loss=loss,
        gradients=gradients,
        updated_params=updates,
        peak_saved_bytes=store.peak_bytes,
        recomputations=recomputations,
        elapsed_seconds=time.perf_counter() - started,
        budget_violations=store.violations,
        fixed_scratch_bytes=fixed_scratch_bytes,
        schedule=tuple(actions),
    )
