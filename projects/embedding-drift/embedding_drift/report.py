"""Distribution comparisons and actionable drift diagnostics."""
from __future__ import annotations

from .summary import Summary


def compare(reference: Summary, batch: Summary, *, mean_threshold: float = 0.25,
            variance_ratio_threshold: float = 2.0, norm_cdf_threshold: float = 0.2,
            projection_cdf_threshold: float = 0.2) -> dict[str, object]:
    if (reference.dimension, reference.seed, reference.projection_count) != (
        batch.dimension, batch.seed, batch.projection_count
    ):
        raise ValueError("reference and batch configurations differ")
    dimensions = []
    alerts = []
    for index, (base, current) in enumerate(zip(reference.dimensions, batch.dimensions)):
        delta = current.mean - base.mean
        variance_ratio = ((current.variance + 1e-12) / (base.variance + 1e-12))
        item = {"index": index, "reference_mean": base.mean, "batch_mean": current.mean,
                "mean_delta": delta, "reference_variance": base.variance,
                "batch_variance": current.variance, "variance_ratio": variance_ratio}
        dimensions.append(item)
        if abs(delta) >= mean_threshold or variance_ratio >= variance_ratio_threshold or variance_ratio <= 1 / variance_ratio_threshold:
            alerts.append({"type": "dimension_drift", **item})
    norm_distance = reference.norm_histogram.cdf_distance(batch.norm_histogram)
    projection_distances = [a.cdf_distance(b) for a, b in zip(reference.projection_histograms,
                                                               batch.projection_histograms)]
    max_projection_distance = max(projection_distances, default=0.0)
    if norm_distance >= norm_cdf_threshold:
        alerts.append({"type": "norm_distribution_drift", "cdf_distance": norm_distance})
    if max_projection_distance >= projection_cdf_threshold:
        alerts.append({"type": "projection_drift", "max_cdf_distance": max_projection_distance,
                       "distances": projection_distances})
    return {"schema_version": 1, "reference_count": reference.count, "batch_count": batch.count,
            "thresholds": {"mean_delta": mean_threshold, "variance_ratio": variance_ratio_threshold,
                           "norm_cdf": norm_cdf_threshold, "projection_cdf": projection_cdf_threshold},
            "norm": {"reference_mean": reference.norms.mean, "batch_mean": batch.norms.mean,
                     "mean_delta": batch.norms.mean - reference.norms.mean,
                     "cdf_distance": norm_distance},
            "max_projection_cdf_distance": max_projection_distance,
            "dimensions": dimensions, "alerts": alerts, "status": "alert" if alerts else "ok"}
