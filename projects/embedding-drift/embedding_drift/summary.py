"""Bounded-memory, mergeable summaries for embedding batches."""
from __future__ import annotations

import math
import random
from collections.abc import Iterable
from dataclasses import dataclass, field


@dataclass
class Moments:
    count: int = 0
    mean: float = 0.0
    m2: float = 0.0

    def add(self, value: float) -> None:
        self.count += 1
        delta = value - self.mean
        self.mean += delta / self.count
        self.m2 += delta * (value - self.mean)

    def merge(self, other: Moments) -> None:
        if not other.count:
            return
        if not self.count:
            self.count, self.mean, self.m2 = other.count, other.mean, other.m2
            return
        total = self.count + other.count
        delta = other.mean - self.mean
        self.m2 += other.m2 + delta * delta * self.count * other.count / total
        self.mean += delta * other.count / total
        self.count = total

    @property
    def variance(self) -> float:
        return self.m2 / self.count if self.count else 0.0

    def to_dict(self) -> dict[str, float | int]:
        return {"count": self.count, "mean": self.mean, "variance": self.variance}


@dataclass
class Histogram:
    """Fixed-width histogram with exact configured bounds; bounded independent of rows."""
    bins: int
    low: float
    high: float
    counts: list[int] = field(init=False)
    underflow: int = 0
    overflow: int = 0

    def __post_init__(self) -> None:
        if self.bins < 2 or not self.low < self.high:
            raise ValueError("histogram requires >=2 bins and low < high")
        self.counts = [0] * self.bins

    def add(self, value: float) -> None:
        if value < self.low:
            self.underflow += 1
        elif value > self.high:
            self.overflow += 1
        else:
            index = min(self.bins - 1, int((value - self.low) / (self.high - self.low) * self.bins))
            self.counts[index] += 1

    def merge(self, other: Histogram) -> None:
        if (self.bins, self.low, self.high) != (other.bins, other.low, other.high):
            raise ValueError("cannot merge histograms with different bounds")
        self.counts = [a + b for a, b in zip(self.counts, other.counts)]
        self.underflow += other.underflow
        self.overflow += other.overflow

    def cdf_distance(self, other: Histogram) -> float:
        if (self.bins, self.low, self.high) != (other.bins, other.low, other.high):
            raise ValueError("cannot compare histograms with different bounds")
        n_a = sum(self.counts) + self.underflow + self.overflow
        n_b = sum(other.counts) + other.underflow + other.overflow
        if not n_a or not n_b:
            return 0.0
        # Include tail mass at the first/last bins, retaining all observations in the CDF.
        cumulative_a, cumulative_b, distance = self.underflow / n_a, other.underflow / n_b, 0.0
        for a, b in zip(self.counts, other.counts):
            cumulative_a += a / n_a
            cumulative_b += b / n_b
            distance = max(distance, abs(cumulative_a - cumulative_b))
        return distance

    @property
    def saturated(self) -> int:
        """Number of observations outside the histogram's configured support."""
        return self.underflow + self.overflow

    def to_dict(self) -> dict[str, object]:
        return {"bins": self.bins, "low": self.low, "high": self.high,
                "counts": self.counts, "underflow": self.underflow, "overflow": self.overflow}


@dataclass
class Summary:
    dimension: int
    seed: int = 17
    projection_count: int = 16
    histogram_bins: int = 64
    window_id: str | None = None
    norm_range: tuple[float, float] = (0.0, 100.0)
    count: int = 0
    dimensions: list[Moments] = field(init=False)
    norms: Moments = field(default_factory=Moments)
    norm_histogram: Histogram = field(init=False)
    projections: list[Moments] = field(init=False)
    projection_histograms: list[Histogram] = field(init=False)

    def __post_init__(self) -> None:
        if self.dimension < 1 or self.projection_count < 1 or self.histogram_bins < 2:
            raise ValueError("dimension and projection_count must be positive and histogram_bins >= 2")
        self.dimensions = [Moments() for _ in range(self.dimension)]
        self.norm_histogram = Histogram(self.histogram_bins, *self.norm_range)
        rng = random.Random(self.seed)
        self._projection_vectors = [
            [rng.choice((-1.0, 1.0)) / math.sqrt(self.dimension) for _ in range(self.dimension)]
            for _ in range(self.projection_count)
        ]
        # Fixed support makes sketches mergeable without retaining observations.
        bound = max(10.0, math.sqrt(self.dimension) * 10.0)
        self.projection_histograms = [Histogram(self.histogram_bins, -bound, bound)
                                      for _ in range(self.projection_count)]
        self.projections = [Moments() for _ in range(self.projection_count)]

    def add(self, vector: Iterable[float]) -> None:
        values = list(vector)
        if len(values) != self.dimension:
            raise ValueError(f"expected dimension {self.dimension}, got {len(values)}")
        if any(not math.isfinite(v) for v in values):
            raise ValueError("embedding values must be finite")
        norm = math.sqrt(math.fsum(v * v for v in values))
        for moment, value in zip(self.dimensions, values):
            moment.add(value)
        self.norms.add(norm)
        self.norm_histogram.add(norm)
        for moment, histogram, projection in zip(self.projections, self.projection_histograms,
                                                  self._projection_vectors):
            value = math.fsum(a * b for a, b in zip(values, projection))
            moment.add(value)
            histogram.add(value)
        self.count += 1

    def merge(self, other: Summary) -> None:
        if (self.dimension, self.seed, self.projection_count, self.histogram_bins, self.norm_range) != (
            other.dimension, other.seed, other.projection_count, other.histogram_bins, other.norm_range
        ):
            raise ValueError("summaries have incompatible configurations")
        for left, right in zip(self.dimensions, other.dimensions):
            left.merge(right)
        self.norms.merge(other.norms)
        self.norm_histogram.merge(other.norm_histogram)
        for left, right in zip(self.projections, other.projections):
            left.merge(right)
        for left, right in zip(self.projection_histograms, other.projection_histograms):
            left.merge(right)
        self.count += other.count

    def to_dict(self) -> dict[str, object]:
        return {"dimension": self.dimension, "count": self.count, "seed": self.seed,
                "window_id": self.window_id,
                "estimator": {"projection_method": "seeded_rademacher",
                              "projection_count": self.projection_count,
                              "histogram_bins": self.histogram_bins,
                              "histogram_support": "fixed; underflow and overflow reported",
                              "cdf_distance": "binned empirical CDF; resolution limited by bin width",
                              "confidence": "no inferential confidence interval; descriptive estimates"},
                "dimensions": [moment.to_dict() for moment in self.dimensions],
                "norm": self.norms.to_dict(), "norm_histogram": self.norm_histogram.to_dict(),
                "projections": [moment.to_dict() for moment in self.projections],
                "projection_histograms": [h.to_dict() for h in self.projection_histograms]}
