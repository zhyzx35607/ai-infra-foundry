# Kubernetes Deployment Rollout Risk Planner

An offline, deterministic planner for rolling Deployment updates. It models old pods, scheduled replacements, readiness delays, and old-pod termination grace periods. Output includes a timestamped event trace, available and unavailable replicas, peak total replicas, duration, and a bottleneck label.

Defaults follow a small practical Deployment: 3 replicas, `maxSurge: 1`, `maxUnavailable: 0`, 10 seconds readiness, 30 seconds termination grace, and no explicit cluster capacity limit. Input is strict JSON; unknown fields are rejected, and invalid strategy/capacity settings return field-specific diagnostics.

Run one or more scenarios (comparison is deterministic and does not use a seed):

```sh
cargo run --manifest-path projects/k8s-rollout-risk-planner/Cargo.toml --offline -- projects/k8s-rollout-risk-planner/scenarios/zero-unavailable.json projects/k8s-rollout-risk-planner/scenarios/surge-enabled.json projects/k8s-rollout-risk-planner/scenarios/capacity-constrained.json
```

`capacity` is optional. The model reports readiness and grace-period costs explicitly and preserves the configured minimum availability throughout the rollout.
