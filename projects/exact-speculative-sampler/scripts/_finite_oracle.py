"""Small exact finite-state oracle for speculative sampling laws."""

from __future__ import annotations

from collections import defaultdict
from math import isclose
from typing import Mapping, Sequence

Distribution = Mapping[int, float]


def normalized_distribution(row: Distribution) -> dict[int, float]:
    values = {int(token): float(probability) for token, probability in row.items()}
    if not values or any(probability < 0.0 for probability in values.values()):
        raise ValueError("distribution must contain nonnegative probabilities")
    total = sum(values.values())
    if not isclose(total, 1.0, rel_tol=0.0, abs_tol=1e-12):
        raise ValueError(f"distribution sums to {total}, expected 1")
    return {token: probability for token, probability in values.items() if probability > 0.0}


def enumerate_target_distribution(
    target_rows: Sequence[Distribution], eos_token: int
) -> dict[tuple[int, ...], float]:
    """Enumerate target sequences through every supplied position, stopping at EOS."""
    rows = [normalized_distribution(row) for row in target_rows]
    sequences: dict[tuple[int, ...], float] = defaultdict(float)

    def visit(position: int, prefix: tuple[int, ...], probability: float) -> None:
        if position == len(rows):
            sequences[prefix] += probability
            return
        for token, token_probability in rows[position].items():
            next_prefix = prefix + (token,)
            branch_probability = probability * token_probability
            if token == eos_token:
                sequences[next_prefix] += branch_probability
            else:
                visit(position + 1, next_prefix, branch_probability)

    visit(0, (), 1.0)
    return dict(sequences)


def _one_round_distribution(
    draft_rows: Sequence[Distribution],
    target_rows: Sequence[Distribution],
    eos_token: int,
) -> dict[tuple[int, ...], float]:
    """Integrate proposals and acceptance/rejection branches for one round."""
    q_rows = [normalized_distribution(row) for row in draft_rows]
    p_rows = [normalized_distribution(row) for row in target_rows]
    if len(p_rows) != len(q_rows) + 1:
        raise ValueError("one target row is required for each draft plus the bonus position")

    outcomes: dict[tuple[int, ...], float] = defaultdict(float)

    def sample_given_proposals(
        proposals: tuple[int, ...], position: int, prefix: tuple[int, ...], probability: float
    ) -> None:
        if position == len(proposals):
            for token, token_probability in p_rows[position].items():
                outcomes[prefix + (token,)] += probability * token_probability
            return

        proposal = proposals[position]
        q_probability = q_rows[position].get(proposal, 0.0)
        if q_probability <= 0.0:
            raise AssertionError("enumerated draft proposal has zero probability")
        target_probability = p_rows[position].get(proposal, 0.0)
        acceptance = min(1.0, target_probability / q_probability)

        accepted_probability = probability * acceptance
        if accepted_probability:
            accepted_prefix = prefix + (proposal,)
            if proposal == eos_token:
                outcomes[accepted_prefix] += accepted_probability
            else:
                sample_given_proposals(
                    proposals, position + 1, accepted_prefix, accepted_probability
                )

        rejected_probability = probability * (1.0 - acceptance)
        if rejected_probability:
            residual = {
                token: max(target_value - q_rows[position].get(token, 0.0), 0.0)
                for token, target_value in p_rows[position].items()
            }
            residual_total = sum(residual.values())
            if residual_total <= 0.0:
                raise AssertionError("a rejected proposal must have positive residual mass")
            for token, residual_value in residual.items():
                if residual_value:
                    outcomes[prefix + (token,)] += (
                        rejected_probability * residual_value / residual_total
                    )

    def enumerate_proposals(position: int, proposals: tuple[int, ...], probability: float) -> None:
        if position == len(q_rows):
            sample_given_proposals(proposals, 0, (), probability)
            return
        for token, token_probability in q_rows[position].items():
            enumerate_proposals(
                position + 1,
                proposals + (token,),
                probability * token_probability,
            )

    enumerate_proposals(0, (), 1.0)
    return dict(outcomes)


def enumerate_speculative_distribution(
    draft_rows: Sequence[Distribution],
    target_rows: Sequence[Distribution],
    eos_token: int,
) -> dict[tuple[int, ...], float]:
    """Enumerate complete output sequences across repeated speculative rounds.

    A rejection returns its replacement and starts the next round at the next
    target position. The final available target position is sampled as a bonus.
    """
    q_rows = [normalized_distribution(row) for row in draft_rows]
    p_rows = [normalized_distribution(row) for row in target_rows]
    if len(p_rows) != len(q_rows) + 1:
        raise ValueError("one target row is required for each draft plus the bonus position")
    horizon = len(p_rows)
    sequences: dict[tuple[int, ...], float] = defaultdict(float)

    def visit(position: int, prefix: tuple[int, ...], probability: float) -> None:
        if position >= horizon:
            sequences[prefix] += probability
            return

        round_draft_count = min(len(q_rows), horizon - position - 1)
        round_q = q_rows[position : position + round_draft_count]
        round_p = p_rows[position : position + round_draft_count + 1]
        for chunk, chunk_probability in _one_round_distribution(round_q, round_p, eos_token).items():
            combined = prefix + chunk
            branch_probability = probability * chunk_probability
            if chunk[-1] == eos_token or len(combined) >= horizon:
                sequences[combined] += branch_probability
            else:
                visit(len(combined), combined, branch_probability)

    visit(0, (), 1.0)
    return dict(sequences)


def compare_distributions(
    expected: Mapping[tuple[int, ...], float],
    actual: Mapping[tuple[int, ...], float],
    tolerance: float = 1e-12,
) -> float:
    keys = set(expected) | set(actual)
    maximum_error = max(
        (abs(expected.get(key, 0.0) - actual.get(key, 0.0)) for key in keys),
        default=0.0,
    )
    if maximum_error > tolerance:
        mismatches = sorted(
            (
                (abs(expected.get(key, 0.0) - actual.get(key, 0.0)), key,
                 expected.get(key, 0.0), actual.get(key, 0.0))
                for key in keys
            ),
            reverse=True,
        )[:5]
        details = "; ".join(
            f"{sequence}: expected {wanted:.12g}, got {found:.12g}"
            for _, sequence, wanted, found in mismatches
        )
        raise AssertionError(f"distribution parity failed (max error {maximum_error:.3g}): {details}")
    return maximum_error


def seeded_distributions(
    vocab_size: int, draft_length: int, seed: int
) -> tuple[list[dict[int, float]], list[dict[int, float]], int]:
    """Build deterministic normalized rows with EOS and support mismatches."""
    import random

    if vocab_size < 2:
        raise ValueError("enumerate-vocab must be at least 2 so EOS is distinct")
    if draft_length < 0:
        raise ValueError("draft-length must be nonnegative")
    rng = random.Random(seed)
    eos_token = vocab_size - 1
    target_rows: list[dict[int, float]] = []
    draft_rows: list[dict[int, float]] = []

    for position in range(draft_length + 1):
        target_weights = [rng.randint(1, 9) for _ in range(vocab_size)]
        draft_weights = [rng.randint(1, 9) for _ in range(vocab_size)]
        if position == 0:
            # A first-position EOS path makes termination part of every run.
            target_weights[eos_token] = max(target_weights[eos_token], 1)
        if position == 1:
            # Exercise both q-only and p-only support at the same position.
            target_weights[0] = 0
            if vocab_size > 2:
                target_weights[1] = max(target_weights[1], 1)
                draft_weights[1] = 0
            else:
                target_weights[eos_token] = max(target_weights[eos_token], 1)
                draft_weights[eos_token] = 0
        target_total = sum(target_weights)
        target_rows.append(
            {token: weight / target_total for token, weight in enumerate(target_weights)}
        )
        if position < draft_length:
            draft_total = sum(draft_weights)
            draft_rows.append(
                {token: weight / draft_total for token, weight in enumerate(draft_weights)}
            )

    return draft_rows, target_rows, eos_token
