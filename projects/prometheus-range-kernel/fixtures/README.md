# Golden fixture provenance

`prometheus-golden.json` pins Prometheus v2.55.0 and exercises the float
algorithms in [`promql/functions.go`](https://github.com/prometheus/prometheus/blob/v2.55.0/promql/functions.go):
`extrapolatedRate` (used by `rate`, `increase`, and `delta`), `instantValue`
(used by `irate`), and `last_over_time`. Inputs and expected outputs are kept
in the fixture so the project verifier can run without a Prometheus service.

The version is tied to the official Linux amd64 release artifact
`prometheus-2.55.0.linux-amd64.tar.gz`. Its SHA-256 is
`7a6b6d5ea003e8d59def294392c64e28338da627bf760cf268e788d6a8832a23`, as listed
in the release's [`sha256sums.txt`](https://github.com/prometheus/prometheus/releases/download/v2.55.0/sha256sums.txt).
The recorded expected values were calculated from the tagged source equations;
the `stale_series` outcome is a kernel status for PromQL's absent vector
element, not a Prometheus result status.

From this crate directory, validate all pinned cases with:

```sh
cargo run --locked --release -- verify --golden fixtures/prometheus-golden.json --seed 1810 --series 1000
```
