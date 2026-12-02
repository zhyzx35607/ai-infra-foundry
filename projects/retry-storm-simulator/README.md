# Retry Storm Simulator

Deterministic discrete-event simulation of service load and retry amplification. Input is strict JSON; dependencies are modeled as one outgoing call per completed request, with latency and timeout behavior controlled by the edge retry policy. Same-time events use insertion order and jitter is generated from the scenario seed and event sequence.

Run `cargo run --offline --manifest-path projects/retry-storm-simulator/Cargo.toml -- scenario.json [--compare]`. The comparison mode reports total event counts for configured policies and a retry-disabled baseline. The report includes per-service arrivals, completions, drops, timeouts, retry counts, peak waiting, amplification, earliest overload and attributed path.
