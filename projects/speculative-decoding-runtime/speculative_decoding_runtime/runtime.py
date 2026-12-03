"""Validated rejection sampling over draft and verifier log probabilities."""

from __future__ import annotations

import math
from dataclasses import dataclass
from typing import Any, Sequence

MAX_VOCAB_SIZE = 65_536
MAX_DRAFT_LENGTH = 256
LOG_NORMALIZATION_TOLERANCE = 1e-3
_MASK_64 = (1 << 64) - 1
_ZERO_SEED = 0x9E3779B97F4A7C15
_XORSHIFT_MULTIPLIER = 2_685_821_657_736_338_717


class ProtocolError(ValueError):
    """Raised when a record violates the bounded input protocol."""


@dataclass(frozen=True)
class _DraftStep:
    token: int
    log_probs: tuple[float, ...]


@dataclass(frozen=True)
class _Record:
    vocab_size: int
    eos_token: int
    seed: int
    draft: tuple[_DraftStep, ...]
    verifier: tuple[tuple[float, ...], ...]


class _XorShift64Star:
    def __init__(self, seed: int) -> None:
        self._state = seed if seed else _ZERO_SEED

    def uniform(self) -> float:
        state = self._state
        state ^= state >> 12
        state ^= (state << 25) & _MASK_64
        state ^= state >> 27
        self._state = state
        output = (state * _XORSHIFT_MULTIPLIER) & _MASK_64
        return (output >> 11) / float(1 << 53)


def _is_integer(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _logsumexp(log_weights: Sequence[float]) -> float:
    maximum = max(log_weights)
    if maximum == -math.inf:
        return -math.inf
    return maximum + math.log(sum(math.exp(value - maximum) for value in log_weights))


def _normalized_log_probs(values: Any, vocab_size: int, label: str) -> tuple[float, ...]:
    if not isinstance(values, list) or len(values) != vocab_size:
        raise ProtocolError(f"{label} must contain exactly vocab_size log probabilities")

    log_probs: list[float] = []
    for index, value in enumerate(values):
        if value is None:
            log_probs.append(-math.inf)
            continue
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise ProtocolError(f"{label}[{index}] must be a finite number or null")
        try:
            log_prob = float(value)
        except (OverflowError, ValueError) as error:
            raise ProtocolError(f"{label}[{index}] must be a finite number or null") from error
        if not math.isfinite(log_prob) or log_prob > 0.0:
            raise ProtocolError(f"{label}[{index}] must be finite and no greater than zero")
        log_probs.append(log_prob)

    normalizer = _logsumexp(log_probs)
    if not math.isfinite(normalizer) or abs(normalizer) > LOG_NORMALIZATION_TOLERANCE:
        raise ProtocolError(f"{label} must normalize to one within log tolerance {LOG_NORMALIZATION_TOLERANCE:g}")
    return tuple(value - normalizer for value in log_probs)


def _parse_record(value: Any) -> _Record:
    if not isinstance(value, dict):
        raise ProtocolError("record must be a JSON object")

    required = {"vocab_size", "eos_token", "seed", "draft", "verifier"}
    missing = required - value.keys()
    if missing:
        raise ProtocolError(f"record is missing required field {sorted(missing)[0]!r}")
    unknown = value.keys() - required
    if unknown:
        raise ProtocolError(f"record contains unknown field {sorted(unknown)[0]!r}")

    vocab_size = value["vocab_size"]
    if not _is_integer(vocab_size) or not 1 <= vocab_size <= MAX_VOCAB_SIZE:
        raise ProtocolError(f"vocab_size must be an integer in [1, {MAX_VOCAB_SIZE}]")

    eos_token = value["eos_token"]
    if not _is_integer(eos_token) or not 0 <= eos_token < vocab_size:
        raise ProtocolError("eos_token must be an integer within the vocabulary")

    seed = value["seed"]
    if not _is_integer(seed) or not 0 <= seed <= _MASK_64:
        raise ProtocolError("seed must be an unsigned 64-bit integer")

    raw_draft = value["draft"]
    if not isinstance(raw_draft, list) or not 1 <= len(raw_draft) <= MAX_DRAFT_LENGTH:
        raise ProtocolError(f"draft must contain between 1 and {MAX_DRAFT_LENGTH} proposals")

    draft: list[_DraftStep] = []
    for position, raw_step in enumerate(raw_draft):
        if not isinstance(raw_step, dict):
            raise ProtocolError(f"draft[{position}] must be an object")
        if "token" not in raw_step or "log_probs" not in raw_step:
            raise ProtocolError(f"draft[{position}] requires token and log_probs")
        unknown_step_fields = raw_step.keys() - {"token", "log_probs"}
        if unknown_step_fields:
            raise ProtocolError(f"draft[{position}] contains unknown field {sorted(unknown_step_fields)[0]!r}")
        token = raw_step["token"]
        if not _is_integer(token) or not 0 <= token < vocab_size:
            raise ProtocolError(f"draft[{position}].token must be within the vocabulary")
        if token == eos_token and position != len(raw_draft) - 1:
            raise ProtocolError("EOS may appear only as the final draft proposal")
        log_probs = _normalized_log_probs(raw_step["log_probs"], vocab_size, f"draft[{position}].log_probs")
        if log_probs[token] == -math.inf:
            raise ProtocolError(f"draft[{position}].token must have positive draft probability")
        draft.append(_DraftStep(token, log_probs))

    raw_verifier = value["verifier"]
    if not isinstance(raw_verifier, list) or len(raw_verifier) not in (len(draft), len(draft) + 1):
        raise ProtocolError("verifier must contain one distribution per proposal and at most one bonus distribution")
    verifier = tuple(
        _normalized_log_probs(distribution, vocab_size, f"verifier[{position}]")
        for position, distribution in enumerate(raw_verifier)
    )

    return _Record(vocab_size, eos_token, seed, tuple(draft), verifier)


def residual_log_weights(
    verifier_log_probs: Sequence[float], draft_log_probs: Sequence[float]
) -> tuple[float, ...]:
    """Return log(max(p-q, 0)) for each token using stable log subtraction."""
    if len(verifier_log_probs) != len(draft_log_probs):
        raise ValueError("verifier and draft distributions must have the same vocabulary size")

    residual: list[float] = []
    for verifier_log_prob, draft_log_prob in zip(verifier_log_probs, draft_log_probs):
        if verifier_log_prob <= draft_log_prob:
            residual.append(-math.inf)
        elif draft_log_prob == -math.inf:
            residual.append(verifier_log_prob)
        else:
            difference = draft_log_prob - verifier_log_prob
            residual.append(verifier_log_prob + math.log(-math.expm1(difference)))
    return tuple(residual)


def _entropy(log_probs: Sequence[float]) -> float:
    terms = []
    for log_prob in log_probs:
        if log_prob != -math.inf:
            probability = math.exp(log_prob)
            terms.append(-probability * log_prob)
    return sum(terms)


def _sample_log_weights(log_weights: Sequence[float], rng: _XorShift64Star) -> int:
    normalizer = _logsumexp(log_weights)
    if not math.isfinite(normalizer):
        raise RuntimeError("cannot sample an empty distribution")
    threshold = rng.uniform()
    cumulative = 0.0
    last_positive = -1
    for token, log_weight in enumerate(log_weights):
        if log_weight == -math.inf:
            continue
        probability = math.exp(log_weight - normalizer)
        if probability <= 0.0:
            continue
        last_positive = token
        cumulative += probability
        if threshold < cumulative:
            return token
    if last_positive < 0:
        raise RuntimeError("cannot sample an empty distribution")
    return last_positive


def decode_record(value: Any) -> dict[str, Any]:
    """Validate and decode one input record into a probability-preserving prefix."""
    record = _parse_record(value)
    rng = _XorShift64Star(record.seed)
    tokens: list[int] = []
    acceptance_probabilities: list[float] = []
    draft_entropies: list[float] = []
    verifier_entropies: list[float] = []
    rejection_position: int | None = None
    fallback_used = False
    bonus_token: int | None = None
    stopped_on_eos = False
    residual_mass = 0.0
    accepted_length = 0

    for position, proposal in enumerate(record.draft):
        verifier_log_probs = record.verifier[position]
        draft_log_probs = proposal.log_probs
        draft_log_prob = draft_log_probs[proposal.token]
        verifier_log_prob = verifier_log_probs[proposal.token]

        if verifier_log_prob >= draft_log_prob:
            acceptance_probability = 1.0
        elif verifier_log_prob == -math.inf:
            acceptance_probability = 0.0
        else:
            acceptance_probability = math.exp(verifier_log_prob - draft_log_prob)

        acceptance_probabilities.append(acceptance_probability)
        draft_entropies.append(_entropy(draft_log_probs))
        verifier_entropies.append(_entropy(verifier_log_probs))

        # Consume a draw for each visited proposal, even when acceptance is certain.
        accepted = rng.uniform() < acceptance_probability
        if accepted:
            tokens.append(proposal.token)
            accepted_length += 1
            if proposal.token == record.eos_token:
                stopped_on_eos = True
                break
            continue

        rejection_position = position
        fallback_used = True
        residual = residual_log_weights(verifier_log_probs, draft_log_probs)
        residual_normalizer = _logsumexp(residual)
        if not math.isfinite(residual_normalizer):
            raise RuntimeError("rejection produced an empty residual distribution")
        residual_mass = math.exp(residual_normalizer)
        fallback_token = _sample_log_weights(residual, rng)
        tokens.append(fallback_token)
        stopped_on_eos = fallback_token == record.eos_token
        break

    else:
        if len(record.verifier) == len(record.draft) + 1:
            bonus_token = _sample_log_weights(record.verifier[-1], rng)
            tokens.append(bonus_token)
            stopped_on_eos = bonus_token == record.eos_token

    return {
        "tokens": tokens,
        "accepted_length": accepted_length,
        "rejection_position": rejection_position,
        "fallback_used": fallback_used,
        "bonus_token": bonus_token,
        "stopped_on_eos": stopped_on_eos,
        "acceptance_probability_mean": sum(acceptance_probabilities) / len(acceptance_probabilities),
        "draft_entropy_mean": sum(draft_entropies) / len(draft_entropies),
        "verifier_entropy_mean": sum(verifier_entropies) / len(verifier_entropies),
        "residual_mass": residual_mass,
        "seed": record.seed,
    }
