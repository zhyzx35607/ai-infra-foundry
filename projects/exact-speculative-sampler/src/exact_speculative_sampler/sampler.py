"""Probability-correct speculative decoding over supplied token distributions.

This module performs sampling only. It does not load models or run inference.
"""

from __future__ import annotations

import math
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from typing import Hashable, Protocol, TypeVar


Token = TypeVar("Token", bound=Hashable)
Distribution = Mapping[Token, float]
_NORMALIZATION_TOLERANCE = 1e-8
_NO_TOKEN = object()


class RandomLike(Protocol):
    """A random source with the same interface as ``random.Random``."""

    def random(self) -> float: ...


RandomSource = Callable[[], float] | Iterable[float] | RandomLike


@dataclass(frozen=True)
class SampleResult:
    """The outcome for one speculative proposal sequence."""

    accepted_prefix: tuple[Hashable, ...]
    replacement_token: Hashable | None
    bonus_token: Hashable | None
    random_draws_consumed: int
    required_target_positions: tuple[int, ...]
    terminated_by_eos: bool

    @property
    def emitted_tokens(self) -> tuple[Hashable, ...]:
        """Return accepted tokens followed by a replacement or bonus token."""

        if self.replacement_token is not None:
            return self.accepted_prefix + (self.replacement_token,)
        if self.bonus_token is not None:
            return self.accepted_prefix + (self.bonus_token,)
        return self.accepted_prefix


@dataclass(frozen=True)
class BatchResult:
    """Outcomes for a batch, preserving the input example order."""

    results: tuple[SampleResult, ...]

    @property
    def random_draws_consumed(self) -> int:
        return sum(result.random_draws_consumed for result in self.results)


class _UniformDraws:
    def __init__(self, source: RandomSource) -> None:
        if callable(source):
            self._draw = source
        elif callable(getattr(source, "random", None)):
            self._draw = source.random  # type: ignore[union-attr]
        else:
            try:
                iterator = iter(source)
            except TypeError as error:
                raise TypeError("random_source must be callable, iterable, or expose random()") from error
            self._draw = lambda: next(iterator)
        self.consumed = 0

    def next(self) -> float:
        try:
            value = float(self._draw())
        except StopIteration as error:
            raise ValueError("random_source ran out of uniform draws") from error
        except (TypeError, ValueError) as error:
            raise ValueError("random_source must produce numeric uniform draws") from error
        if not math.isfinite(value) or value < 0.0 or value >= 1.0:
            raise ValueError(f"uniform draw must be finite and in [0, 1), got {value!r}")
        self.consumed += 1
        return value


def _validated_distribution(distribution: Distribution, label: str) -> dict[Hashable, float]:
    if not isinstance(distribution, Mapping):
        raise TypeError(f"{label} must be a token-to-probability mapping")
    if not distribution:
        raise ValueError(f"{label} must contain at least one token")

    probabilities: dict[Hashable, float] = {}
    for token, probability in distribution.items():
        if not isinstance(token, Hashable):
            raise TypeError(f"{label} contains an unhashable token")
        if token is None:
            raise ValueError(f"{label} uses reserved token None")
        try:
            value = float(probability)
        except (TypeError, ValueError) as error:
            raise ValueError(f"{label}[{token!r}] must be numeric") from error
        if not math.isfinite(value) or value < 0.0:
            raise ValueError(f"{label}[{token!r}] must be finite and nonnegative")
        probabilities[token] = value

    total = math.fsum(probabilities.values())
    if not math.isfinite(total) or total <= 0.0:
        raise ValueError(f"{label} must have positive total probability")
    if abs(total - 1.0) > _NORMALIZATION_TOLERANCE:
        raise ValueError(f"{label} must sum to 1, got {total:.17g}")
    return {token: probability / total for token, probability in probabilities.items()}


def _categorical_sample(distribution: Mapping[Hashable, float], draws: _UniformDraws) -> Hashable:
    value = draws.next()
    cumulative = 0.0
    last_positive: Hashable | object = _NO_TOKEN
    for token, probability in distribution.items():
        if probability <= 0.0:
            continue
        last_positive = token
        cumulative += probability
        if value < cumulative:
            return token
    # Floating-point summation can leave the final cumulative value just below 1.
    if last_positive is not _NO_TOKEN:
        return last_positive  # type: ignore[return-value]
    raise ValueError("cannot sample a distribution with no positive probability")


def _residual_distribution(
    target: Mapping[Hashable, float], draft: Mapping[Hashable, float]
) -> dict[Hashable, float]:
    residual = {
        token: max(target.get(token, 0.0) - draft.get(token, 0.0), 0.0)
        for token in dict.fromkeys((*target.keys(), *draft.keys()))
    }
    mass = math.fsum(residual.values())
    if mass <= 0.0:
        raise ArithmeticError("rejection occurred with an empty residual distribution")
    return {token: probability / mass for token, probability in residual.items() if probability > 0.0}


def sample_batch(
    draft_tokens: Sequence[Sequence[Token]],
    draft_distributions: Sequence[Sequence[Distribution]],
    target_distributions: Sequence[Sequence[Distribution]],
    *,
    random_source: RandomSource,
    eos_token: Token | None = None,
) -> BatchResult:
    """Sample a speculative decoding round for a ragged batch.

    Each draft row contains proposed tokens. Its q row contains the distribution
    that proposed each token, and its p row contains target distributions at
    all draft positions plus one bonus position. Thus each p row must have
    ``len(draft_tokens[row]) + 1`` entries. The returned target positions are
    the p indices used by the realized path, not model calls.

    One uniform draw is consumed for every reached acceptance decision, even
    when its probability is one. A rejection consumes one more draw for the
    normalized ``max(p-q, 0)`` residual. An all-accepted path consumes one
    final draw to sample the target bonus token.
    """

    batch_size = len(draft_tokens)
    if len(draft_distributions) != batch_size or len(target_distributions) != batch_size:
        raise ValueError("draft tokens and distribution batches must have equal lengths")
    if eos_token is not None and not isinstance(eos_token, Hashable):
        raise TypeError("eos_token must be hashable or None")

    prepared_rows: list[
        tuple[Sequence[Token], list[dict[Hashable, float]], list[dict[Hashable, float]]]
    ] = []
    for row_index, (tokens, q_row, p_row) in enumerate(
        zip(draft_tokens, draft_distributions, target_distributions)
    ):
        if len(tokens) != len(q_row):
            raise ValueError(
                f"draft row {row_index} has {len(tokens)} tokens but {len(q_row)} draft distributions"
            )
        if len(p_row) != len(tokens) + 1:
            raise ValueError(
                f"target row {row_index} needs {len(tokens) + 1} distributions, got {len(p_row)}"
            )

        normalized_q = [
            _validated_distribution(distribution, f"draft row {row_index} position {position}")
            for position, distribution in enumerate(q_row)
        ]
        normalized_p = [
            _validated_distribution(distribution, f"target row {row_index} position {position}")
            for position, distribution in enumerate(p_row)
        ]
        for position, token in enumerate(tokens):
            if normalized_q[position].get(token, 0.0) <= 0.0:
                raise ValueError(
                    f"draft row {row_index} token at position {position} has zero probability under q"
                )
        prepared_rows.append((tokens, normalized_q, normalized_p))

    draws = _UniformDraws(random_source)
    results: list[SampleResult] = []
    for tokens, normalized_q, normalized_p in prepared_rows:
        accepted: list[Hashable] = []
        target_positions: list[int] = []
        draws_before_row = draws.consumed
        replacement: Hashable | None = None
        bonus: Hashable | None = None
        terminated = False
        rejected = False

        for position, token in enumerate(tokens):
            q = normalized_q[position]
            p = normalized_p[position]
            draft_probability = q.get(token, 0.0)

            target_positions.append(position)
            acceptance_probability = min(1.0, p.get(token, 0.0) / draft_probability)
            if draws.next() < acceptance_probability:
                accepted.append(token)
                if eos_token is not None and token == eos_token:
                    terminated = True
                    break
                continue

            residual = _residual_distribution(p, q)
            replacement = _categorical_sample(residual, draws)
            terminated = eos_token is not None and replacement == eos_token
            rejected = True
            break

        if not rejected and not terminated:
            bonus_position = len(tokens)
            target_positions.append(bonus_position)
            bonus = _categorical_sample(normalized_p[bonus_position], draws)
            terminated = eos_token is not None and bonus == eos_token

        results.append(
            SampleResult(
                accepted_prefix=tuple(accepted),
                replacement_token=replacement,
                bonus_token=bonus,
                random_draws_consumed=draws.consumed - draws_before_row,
                required_target_positions=tuple(target_positions),
                terminated_by_eos=terminated,
            )
        )

    return BatchResult(results=tuple(results))
