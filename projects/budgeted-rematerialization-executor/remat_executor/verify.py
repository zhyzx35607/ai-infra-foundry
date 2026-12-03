"""Verification and benchmark CLI for the rematerialized chain executor."""

from __future__ import annotations

import argparse
import json
import math
import time
from dataclasses import dataclass
from typing import Any

import numpy as np

from .ops import Chain, Op, forward, store_all
from .scheduler import run_rematerialized


RELATIVE_GRADIENT_TOLERANCE = 1.0e-6
FINITE_DIFFERENCE_TOLERANCE = 2.0e-5
LEARNING_RATE = 1.0e-2


@dataclass
class CaseResult:
    index: int
    budget_bytes: int
    peak_saved_bytes: int
    recomputations: int
    elapsed_seconds: float
    gradient_relative_error: float
    update_relative_error: float
    loss: float
    budget_violations: int

    def as_dict(self) -> dict[str, Any]:
        return {
            "index": self.index,
            "budget_bytes": self.budget_bytes,
            "peak_saved_bytes": self.peak_saved_bytes,
            "recomputations": self.recomputations,
            "elapsed_seconds": self.elapsed_seconds,
            "gradient_relative_error": self.gradient_relative_error,
            "update_relative_error": self.update_relative_error,
            "loss": self.loss,
            "budget_violations": self.budget_violations,
        }


def _fixture(seed: int, index: int) -> tuple[Chain, np.ndarray, np.ndarray]:
    """Create reproducible, small chains that exercise all operator rules."""
    rng = np.random.default_rng(np.random.SeedSequence([seed, index]))
    width = int(rng.integers(3, 8))
    depth = int(rng.integers(6, 13))
    ops: list[Op] = []
    # Repeating the sequence makes every chain exercise each supported VJP.
    kinds = ("affine", "tanh", "relu", "affine", "residual_add")
    for i in range(depth):
        kind = kinds[i % len(kinds)]
        if kind == "affine":
            weight = rng.normal(0.0, 0.25, size=(width, width)).astype(np.float64)
            bias = rng.normal(0.0, 0.05, size=(width,)).astype(np.float64)
            ops.append(Op(kind, weight=weight, bias=bias))
        elif kind == "residual_add":
            # The predecessor + a prior same-width activation is differentiable
            # through both edges and makes additive gradient accumulation visible.
            skip = max(0, len(ops) - 2)
            ops.append(Op(kind, skip=skip))
        else:
            ops.append(Op(kind))
    inputs = rng.normal(size=(width,)).astype(np.float64)
    target = rng.normal(size=(width,)).astype(np.float64)
    return Chain(ops), inputs, target


def _flatten_reference(per_op_grads: Any) -> dict[str, np.ndarray]:
    """Normalize the reference's per-op dictionaries to scheduler key names."""
    flattened: dict[str, np.ndarray] = {}
    if isinstance(per_op_grads, dict):
        for key, value in per_op_grads.items():
            flattened[str(key)] = np.asarray(value)
        return flattened
    for index, grads in enumerate(per_op_grads):
        if grads is None:
            continue
        for name, value in grads.items():
            flattened[f"op{index}.{name}"] = np.asarray(value)
    return flattened


def _flatten_parameters(chain: Chain) -> dict[str, np.ndarray]:
    values: dict[str, np.ndarray] = {}
    for index, op in enumerate(chain.ops):
        for name in ("weight", "bias"):
            value = getattr(op, name, None)
            if value is not None:
                values[f"op{index}.{name}"] = np.asarray(value)
    return values


def _relative_error(actual: dict[str, Any], expected: dict[str, Any]) -> float:
    if set(actual) != set(expected):
        missing = sorted(set(expected) - set(actual))
        extra = sorted(set(actual) - set(expected))
        raise AssertionError(f"parameter key mismatch; missing={missing}, extra={extra}")
    numerator_sq = 0.0
    denominator_sq = 0.0
    for key in sorted(expected):
        a = np.asarray(actual[key], dtype=np.float64)
        e = np.asarray(expected[key], dtype=np.float64)
        if a.shape != e.shape:
            raise AssertionError(f"shape mismatch for {key}: {a.shape} != {e.shape}")
        if not np.all(np.isfinite(a)):
            raise AssertionError(f"non-finite values in {key}")
        numerator_sq += float(np.sum(np.square(a - e)))
        denominator_sq += float(np.sum(np.square(e)))
    return math.sqrt(numerator_sq) / max(math.sqrt(denominator_sq), 1.0e-12)


def _objective(chain: Chain, inputs: np.ndarray, target: np.ndarray) -> float:
    activations = forward(chain, inputs)
    output = np.asarray(activations[-1])
    delta = output - target
    return 0.5 * float(np.sum(delta * delta))


def _finite_difference_check(seed: int) -> dict[str, float | int]:
    chain, inputs, target = _fixture(seed ^ 0x5EED, 0)
    objective, per_op_grads, _ = store_all(chain, inputs, target, learning_rate=0.0)
    analytic = _flatten_reference(per_op_grads)
    params = _flatten_parameters(chain)
    epsilon = 1.0e-6
    max_absolute = 0.0
    max_relative = 0.0
    checked = 0
    for key, parameter in params.items():
        gradient = analytic[key]
        # Exercise every scalar parameter. This remains quick for the tiny fixture.
        for position in np.ndindex(parameter.shape):
            original = float(parameter[position])
            parameter[position] = original + epsilon
            plus = _objective(chain, inputs, target)
            parameter[position] = original - epsilon
            minus = _objective(chain, inputs, target)
            parameter[position] = original
            numeric = (plus - minus) / (2.0 * epsilon)
            expected = float(gradient[position])
            absolute = abs(numeric - expected)
            relative = absolute / max(abs(numeric), abs(expected), 1.0e-8)
            max_absolute = max(max_absolute, absolute)
            max_relative = max(max_relative, relative)
            checked += 1
    if not math.isfinite(float(objective)) or checked == 0:
        raise AssertionError("finite-difference fixture did not produce a valid objective")
    if max_relative > FINITE_DIFFERENCE_TOLERANCE:
        raise AssertionError(
            "finite-difference gradient check failed: "
            f"relative error {max_relative:.3e} exceeds "
            f"{FINITE_DIFFERENCE_TOLERANCE:.3e}"
        )
    return {
        "checked_parameters": checked,
        "max_absolute_error": max_absolute,
        "max_relative_error": max_relative,
        "tolerance": FINITE_DIFFERENCE_TOLERANCE,
    }


def _run_case(index: int, chain: Chain, inputs: np.ndarray, target: np.ndarray,
              budget_bytes: int) -> CaseResult:
    reference_loss, per_op_grads, _ = store_all(
        chain, inputs, target, learning_rate=LEARNING_RATE
    )
    reference_grads = _flatten_reference(per_op_grads)
    reference_parameters = _flatten_parameters(chain)
    reference_updates = {
        key: value - LEARNING_RATE * reference_grads[key]
        for key, value in reference_parameters.items()
    }
    result = run_rematerialized(
        chain, inputs, target, budget_bytes, learning_rate=LEARNING_RATE
    )
    gradients = _flatten_reference(result.gradients)
    if isinstance(result.updated_params, Chain):
        updates = _flatten_parameters(result.updated_params)
    else:
        updates = {
            str(key): np.asarray(value)
            for key, value in result.updated_params.items()
        }
    gradient_error = _relative_error(gradients, reference_grads)
    update_error = _relative_error(updates, reference_updates)
    peak = int(result.peak_saved_bytes)
    violations = int(result.budget_violations)
    if peak > budget_bytes:
        violations += 1
    if violations:
        raise AssertionError(
            f"accepted run exceeded activation budget: peak={peak}, "
            f"budget={budget_bytes}, reported violations={violations}"
        )
    if gradient_error > RELATIVE_GRADIENT_TOLERANCE:
        raise AssertionError(
            f"gradient disagreement {gradient_error:.3e} exceeds "
            f"{RELATIVE_GRADIENT_TOLERANCE:.3e}"
        )
    if update_error > RELATIVE_GRADIENT_TOLERANCE:
        raise AssertionError(
            f"parameter update disagreement {update_error:.3e} exceeds "
            f"{RELATIVE_GRADIENT_TOLERANCE:.3e}"
        )
    actual_loss = float(result.loss if hasattr(result, "loss") else reference_loss)
    loss_error = abs(actual_loss - float(reference_loss)) / max(abs(float(reference_loss)), 1.0)
    if loss_error > RELATIVE_GRADIENT_TOLERANCE:
        raise AssertionError(f"objective disagreement {loss_error:.3e} exceeds tolerance")
    return CaseResult(
        index=index,
        budget_bytes=budget_bytes,
        peak_saved_bytes=peak,
        recomputations=int(result.recomputations),
        elapsed_seconds=float(result.elapsed_seconds),
        gradient_relative_error=gradient_error,
        update_relative_error=update_error,
        loss=actual_loss,
        budget_violations=violations,
    )


def _budget_sweep(seed: int) -> dict[str, Any]:
    chain, inputs, target = _fixture(seed ^ 0xB0D6E7, 0)
    activation_bytes = int(np.asarray(inputs).nbytes)
    # Probe from the smallest budget upward. Rejections are expected until the
    # recursive schedule has room for its required live checkpoint set.
    candidates = sorted({0, activation_bytes, 2 * activation_bytes,
                         3 * activation_bytes, 4 * activation_bytes,
                         8 * activation_bytes})
    rejected: list[int] = []
    accepted: list[CaseResult] = []
    for budget in candidates:
        try:
            accepted.append(_run_case(budget, chain, inputs, target, budget))
        except (ValueError, MemoryError) as exc:
            rejected.append(budget)
            # Budget failures are the only expected rejection. A numerical or
            # accounting assertion should propagate to fail the verification.
            if "budget" not in str(exc).lower() and "activation" not in str(exc).lower():
                raise
    if not accepted:
        raise AssertionError("budget sweep found no feasible budget")
    if not rejected:
        raise AssertionError("budget sweep did not exercise infeasible-budget rejection")
    # The tightest accepted schedule must actually recompute work.
    tightest = min(accepted, key=lambda item: item.budget_bytes)
    if len(chain.ops) > 1 and tightest.recomputations <= 0:
        raise AssertionError("constrained accepted run performed no forward recomputation")
    accepted_reports = [item.as_dict() for item in accepted]
    for report in accepted_reports:
        report.pop("index", None)
    return {
        "activation_bytes_per_node": activation_bytes,
        "rejected_budgets_bytes": rejected,
        "accepted_runs": accepted_reports,
    }


def verify(seed: int = 52, chains: int = 100,
           do_budget_sweep: bool = False,
           do_finite_difference: bool = False) -> dict[str, Any]:
    if chains <= 0:
        raise ValueError("--chains must be a positive integer")
    cases: list[CaseResult] = []
    total_recomputations = 0
    for index in range(chains):
        chain, inputs, target = _fixture(seed, index)
        # Keep only mandatory historical residual operands plus one working
        # checkpoint; any additional interval split must rematerialize instead.
        residual_nodes = {op.skip for op in chain.ops if op.kind == "residual_add"}
        budget = (len(residual_nodes) + 1) * int(inputs.nbytes)
        result = _run_case(index, chain, inputs, target, budget)
        cases.append(result)
        total_recomputations += result.recomputations
    started = time.perf_counter()
    sweep = _budget_sweep(seed) if do_budget_sweep else None
    finite_difference = _finite_difference_check(seed) if do_finite_difference else None
    auxiliary_seconds = time.perf_counter() - started
    return {
        "seed": seed,
        "chains": chains,
        "relative_gradient_tolerance": RELATIVE_GRADIENT_TOLERANCE,
        "finite_difference_tolerance": FINITE_DIFFERENCE_TOLERANCE,
        "accepted_run_budget_violations": sum(item.budget_violations for item in cases),
        "actual_peak_saved_bytes": max(item.peak_saved_bytes for item in cases),
        "total_forward_recomputations": total_recomputations,
        "elapsed_seconds": sum(item.elapsed_seconds for item in cases),
        "auxiliary_elapsed_seconds": auxiliary_seconds,
        "max_gradient_relative_error": max(item.gradient_relative_error for item in cases),
        "max_update_relative_error": max(item.update_relative_error for item in cases),
        "cases": [item.as_dict() for item in cases],
        "budget_sweep": sweep,
        "finite_difference": finite_difference,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, default=52)
    parser.add_argument("--chains", type=int, default=100)
    parser.add_argument("--budget-sweep", action="store_true")
    parser.add_argument("--finite-difference", action="store_true")
    parser.add_argument("--json", action="store_true", dest="as_json")
    args = parser.parse_args(argv)
    report = verify(
        seed=args.seed,
        chains=args.chains,
        do_budget_sweep=args.budget_sweep,
        do_finite_difference=args.finite_difference,
    )
    if args.as_json:
        print(json.dumps(report, sort_keys=True, separators=(",", ":")))
    else:
        print(
            f"verified {report['chains']} chains; peak saved bytes="
            f"{report['actual_peak_saved_bytes']}; recomputations="
            f"{report['total_forward_recomputations']}; elapsed="
            f"{report['elapsed_seconds']:.6f}s; max relative gradient error="
            f"{report['max_gradient_relative_error']:.3e}"
        )
        if report["budget_sweep"] is not None:
            sweep = report["budget_sweep"]
            print(
                f"budget sweep: {len(sweep['rejected_budgets_bytes'])} rejected, "
                f"{len(sweep['accepted_runs'])} accepted"
            )
        if report["finite_difference"] is not None:
            finite = report["finite_difference"]
            print(
                f"finite difference: {finite['checked_parameters']} parameters, "
                f"max relative error={finite['max_relative_error']:.3e}"
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
