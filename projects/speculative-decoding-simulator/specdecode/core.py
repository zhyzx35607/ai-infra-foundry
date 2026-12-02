"""Distribution sampling, speculative verification, and cost accounting."""

from __future__ import annotations

import random
from dataclasses import dataclass


@dataclass(frozen=True)
class Distribution:
    """Categorical token distribution over integer token IDs."""

    probabilities: tuple[float, ...]

    def __post_init__(self) -> None:
        if not self.probabilities or any(p < 0 for p in self.probabilities):
            raise ValueError("probabilities must be non-empty and non-negative")
        if abs(sum(self.probabilities) - 1.0) > 1e-9:
            raise ValueError("probabilities must sum to one")

    @classmethod
    def peaked(cls, vocab_size: int, peak: float) -> Distribution:
        if vocab_size < 2 or not 1 / vocab_size <= peak <= 1:
            raise ValueError("peak must be between uniform probability and one")
        tail = (1 - peak) / (vocab_size - 1)
        return cls((peak,) + (tail,) * (vocab_size - 1))

    @classmethod
    def uniform(cls, vocab_size: int) -> Distribution:
        if vocab_size < 1:
            raise ValueError("vocab_size must be positive")
        return cls((1 / vocab_size,) * vocab_size)

    def sample(self, rng: random.Random) -> int:
        value = rng.random()
        cumulative = 0.0
        for token, probability in enumerate(self.probabilities):
            cumulative += probability
            if value < cumulative:
                return token
        return len(self.probabilities) - 1

    def residual(self, draft: Distribution) -> Distribution:
        if len(self.probabilities) != len(draft.probabilities):
            raise ValueError("draft and target vocabularies must match")
        weights = tuple(
            max(target - proposal, 0.0)
            for target, proposal in zip(
                self.probabilities, draft.probabilities, strict=True
            )
        )
        total = sum(weights)
        if total <= 1e-15:
            return self
        return Distribution(tuple(weight / total for weight in weights))


@dataclass(frozen=True)
class SimulationConfig:
    draft_length: int = 4
    rounds: int = 10000
    seed: int = 1
    draft_cost: float = 0.2
    verify_cost: float = 1.0
    fallback_cost: float = 1.0

    def __post_init__(self) -> None:
        if self.draft_length < 1 or self.rounds < 1:
            raise ValueError("draft_length and rounds must be positive")
        if min(self.draft_cost, self.verify_cost, self.fallback_cost) < 0:
            raise ValueError("costs must be non-negative")


@dataclass(frozen=True)
class SimulationResult:
    proposed: int
    accepted: int
    corrected: int
    output_tokens: int
    elapsed_cost: float
    baseline_cost: float

    @property
    def acceptance_rate(self) -> float:
        return self.accepted / self.proposed if self.proposed else 0.0

    @property
    def throughput(self) -> float:
        return self.output_tokens / self.elapsed_cost if self.elapsed_cost else 0.0

    @property
    def baseline_throughput(self) -> float:
        return self.output_tokens / self.baseline_cost if self.baseline_cost else 0.0

    @property
    def speedup(self) -> float:
        return self.baseline_cost / self.elapsed_cost if self.elapsed_cost else 0.0


def simulate(
    target: Distribution, draft: Distribution, config: SimulationConfig
) -> SimulationResult:
    """Run independent verification rounds using the standard p/q accept rule."""
    if len(target.probabilities) != len(draft.probabilities):
        raise ValueError("draft and target vocabularies must match")
    rng = random.Random(config.seed)
    accepted = proposed = corrected = outputs = 0
    elapsed = baseline = 0.0
    residual = target.residual(draft)
    for _ in range(config.rounds):
        count = 0
        rejected = False
        for _ in range(config.draft_length):
            token = draft.sample(rng)
            proposed += 1
            q = draft.probabilities[token]
            p = target.probabilities[token]
            if q > 0 and rng.random() < min(1.0, p / q):
                accepted += 1
                count += 1
            else:
                rejected = True
                residual.sample(rng)
                corrected += 1
                count += 1
                break
        if not rejected:
            count += 1
        outputs += count
        elapsed += config.draft_length * config.draft_cost + config.verify_cost
        if rejected:
            elapsed += config.fallback_cost
        baseline += count * config.verify_cost
    return SimulationResult(proposed, accepted, corrected, outputs, elapsed, baseline)
