# Partitioned Streaming Quantile Aggregation

This Go module provides bounded per-partition quantile summaries and deterministic workload replay. A `Summary` retains at most `Config.MaxCentroids` weighted representatives, tracks exact sample count and extrema, and can merge summaries with identical configuration. Updates reject non-finite inputs. Merge checks configuration and count overflow before changing summary state.

Each centroid represents a contiguous ordered set of sample ranks and tracks the corresponding minimum and maximum input value. Quantile lookup uses nearest-rank target `ceil(q*n)`. `Diagnostics.RankErrorBound` uses the largest centroid weight plus two ranks when its mean lies strictly inside the represented value interval, divided by total observations. This covers error in the reported value's empirical rank interval. Nearest-rank rounding contributes at most one additional observation's normalized rank. For fewer than two observations, queries and diagnostics flag insufficient samples. Replay measures observed error using the empirical rank interval for each reported value.

Run the JSONL replay from this directory:

```sh
go run ./cmd/quantile-replay -count 20000 -seed 42 -partitions 12 -skew 0.8 -distribution skewed -centroids 128 -orders forward,reverse,balanced
```

Each output line is one quantile/order result with workload and merge configuration, estimate, exact nearest-rank reference, observed rank error, retained centroid count, capacity, and rank-error bound. `-skew` is the fraction of generated observations routed to partition zero, while other observations are distributed uniformly. Valid merge orders are `forward`, `reverse`, and `balanced`.

Verification commands:

```sh
go test ./...
go vet ./...
```
