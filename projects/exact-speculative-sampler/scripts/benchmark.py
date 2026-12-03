#!/usr/bin/env python3
"""Measure output parity and yield, with a simulated batch call per round."""

from __future__ import annotations

import argparse
from collections import Counter
from pathlib import Path
import random
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from _finite_oracle import (  # noqa: E402
    compare_distributions,
    enumerate_speculative_distribution,
    enumerate_target_distribution,
    seeded_distributions,
)
from exact_speculative_sampler import sample_batch  # noqa: E402


def draw_token(row: dict[int, float], rng: random.Random) -> int:
    threshold = rng.random()
    cumulative = 0.0
    last_token = -1
    for token, probability in row.items():
        if probability <= 0.0:
            continue
        last_token = token
        cumulative += probability
        if threshold < cumulative:
            return token
    if last_token < 0:
        raise AssertionError("cannot sample an empty distribution")
    return last_token


def sample_sequences(
    sample_count: int,
    draft_rows: list[dict[int, float]],
    target_rows: list[dict[int, float]],
    eos_token: int,
    seed: int,
) -> tuple[list[tuple[int, ...]], int, int, int, int, int]:
    """Run batched rounds until each sample reaches the horizon or emits EOS."""
    sampler_rng = random.Random(seed)
    proposal_rng = random.Random(seed ^ 0x5EED_132)
    horizon = len(target_rows)
    draft_length = len(draft_rows)
    outputs: list[tuple[int, ...]] = [()] * sample_count
    positions = [0] * sample_count
    accepted_tokens = 0
    proposed_tokens = 0
    target_calls = 0
    sample_rounds = 0
    target_positions = 0

    while True:
        active = [index for index, position in enumerate(positions) if position < horizon]
        if not active:
            break

        draft_tokens_batch: list[list[int]] = []
        draft_rows_batch: list[list[dict[int, float]]] = []
        target_rows_batch: list[list[dict[int, float]]] = []
        for sample_index in active:
            position = positions[sample_index]
            round_draft_length = min(draft_length, horizon - position - 1)
            possible_draft_rows = draft_rows[position : position + round_draft_length]
            draft_tokens: list[int] = []
            for row in possible_draft_rows:
                token = draw_token(row, proposal_rng)
                draft_tokens.append(token)
                if token == eos_token:
                    break
            current_draft_rows = possible_draft_rows[: len(draft_tokens)]
            draft_tokens_batch.append(draft_tokens)
            draft_rows_batch.append(current_draft_rows)
            target_rows_batch.append(
                target_rows[position : position + len(draft_tokens) + 1]
            )
            proposed_tokens += len(draft_tokens)

        batch = sample_batch(
            draft_tokens_batch,
            draft_rows_batch,
            target_rows_batch,
            eos_token=eos_token,
            random_source=sampler_rng,
        )
        target_calls += 1
        sample_rounds += len(active)
        for sample_index, result in zip(active, batch.results):
            emitted = tuple(result.emitted_tokens)
            if not emitted:
                raise AssertionError("sampler returned no token for a nonempty target horizon")
            if eos_token in emitted and emitted[-1] != eos_token:
                raise AssertionError("sampler emitted tokens after EOS")
            if result.terminated_by_eos != (emitted[-1] == eos_token):
                raise AssertionError("EOS termination flag disagrees with emitted tokens")
            accepted_tokens += len(result.accepted_prefix)
            target_positions += len(result.required_target_positions)
            outputs[sample_index] += emitted
            positions[sample_index] += len(emitted)
            if result.terminated_by_eos:
                positions[sample_index] = horizon

    return (
        outputs,
        accepted_tokens,
        proposed_tokens,
        target_calls,
        sample_rounds,
        target_positions,
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", type=int, default=200_000)
    parser.add_argument("--seed", type=int, default=132)
    parser.add_argument("--max-frequency-error", type=float, default=0.01)
    args = parser.parse_args()
    if args.samples <= 0:
        parser.error("--samples must be positive")
    if not 0.0 <= args.max_frequency_error:
        parser.error("--max-frequency-error must be nonnegative")

    vocab_size = 4
    draft_length = 3
    draft_rows, target_rows, eos_token = seeded_distributions(
        vocab_size, draft_length, args.seed
    )
    exact_target = enumerate_target_distribution(target_rows, eos_token)
    exact_speculative = enumerate_speculative_distribution(
        draft_rows, target_rows, eos_token
    )
    exact_error = compare_distributions(exact_target, exact_speculative)

    (
        outputs,
        accepted_tokens,
        proposed_tokens,
        target_calls,
        sample_rounds,
        target_positions,
    ) = sample_sequences(args.samples, draft_rows, target_rows, eos_token, args.seed)
    empirical = Counter(outputs)
    all_sequences = set(exact_target) | set(empirical)
    errors = {
        sequence: abs(exact_target.get(sequence, 0.0) - empirical.get(sequence, 0) / args.samples)
        for sequence in all_sequences
    }
    maximum_frequency_error = max(errors.values(), default=0.0)
    if maximum_frequency_error > args.max_frequency_error:
        worst = max(errors, key=errors.get)
        raise AssertionError(
            f"empirical target parity failed: sequence={worst}, "
            f"exact={exact_target.get(worst, 0.0):.6f}, "
            f"observed={empirical.get(worst, 0) / args.samples:.6f}, "
            f"max error={maximum_frequency_error:.6f}, "
            f"limit={args.max_frequency_error:.6f}"
        )

    eos_terminated = sum(bool(sequence) and sequence[-1] == eos_token for sequence in outputs)
    if eos_terminated == 0:
        raise AssertionError("no sample terminated on EOS")
    if any(eos_token in sequence and sequence[-1] != eos_token for sequence in outputs):
        raise AssertionError("an output sequence continued after EOS")

    acceptance_rate = accepted_tokens / proposed_tokens if proposed_tokens else 0.0
    accepted_per_call = accepted_tokens / target_calls if target_calls else 0.0
    emitted_per_call = sum(map(len, outputs)) / target_calls if target_calls else 0.0
    positions_per_call = target_positions / target_calls if target_calls else 0.0
    accepted_per_sample_round = accepted_tokens / sample_rounds if sample_rounds else 0.0
    emitted_per_sample_round = sum(map(len, outputs)) / sample_rounds if sample_rounds else 0.0
    print(
        "benchmark passed: "
        f"samples={args.samples} seed={args.seed} vocab={vocab_size} "
        f"draft_length={draft_length} sequences={len(exact_target)} "
        f"exact_oracle_max_error={exact_error:.3g} "
        f"empirical_max_frequency_error={maximum_frequency_error:.6f} "
        f"eos_terminated={eos_terminated}/{args.samples} "
        f"acceptance_rate={acceptance_rate:.4f} "
        f"simulated_target_batch_calls={target_calls} sample_rounds={sample_rounds} "
        f"accepted_tokens_per_simulated_target_call={accepted_per_call:.4f} "
        f"emitted_tokens_per_simulated_target_call={emitted_per_call:.4f} "
        f"accepted_tokens_per_sample_round={accepted_per_sample_round:.4f} "
        f"emitted_tokens_per_sample_round={emitted_per_sample_round:.4f} "
        f"target_positions_per_simulated_call={positions_per_call:.4f}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
