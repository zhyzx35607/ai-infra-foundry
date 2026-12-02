# Kubernetes Deployment Rollout Risk Planner

An offline deterministic planner for Deployment rollouts. It models old and replacement replicas as discrete readiness and termination events and reports availability, replica peaks, duration, and the active bottleneck at every step. Defaults preserve the existing profile: 3 replicas, surge 1, unavailable 0, 10 seconds readiness, 30 seconds termination grace, and no explicit capacity limit.

Run `cargo run --manifest-path projects/k8s-rollout-risk-planner/Cargo.toml --offline -- --input projects/k8s-rollout-risk-planner/scenarios/comparison.json` for the checked-in comparison. Input may also be read from stdin. A single object accepts `deployment`; comparisons accept a `scenarios` array. The original CLI form with one or more scenario file paths remains supported.

The simulator is deterministic and has no random seed. Durations are estimates under the model that all scheduled replicas begin readiness concurrently and termination grace begins when an old replica is selected for termination. Input rejects unknown fields and returns field-specific configuration diagnostics.
