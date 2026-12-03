# Local programs

Start the example collector and gateway in separate terminals:

```sh
go run ./cmd/collector -listen :4319
go run ./cmd/gateway -listen :4318 -upstream http://127.0.0.1:4319/v1/traces
```

The producer sends two-span traces child-first. It withholds trace 0's root for
one decision window, then sends that root and another span after the partial
trace has timed out. Set `-decision-wait` to the same value used by the gateway:

```sh
go run ./cmd/producer -url http://127.0.0.1:4318/v1/traces -traces 100 -decision-wait 5s
```

To see deterministic overload shedding, run the gateway with a small
`-max-resident-traces` value (for example `16`) and a longer
`-decision-wait` (for example `1m`), then produce more traces using the same
producer `-decision-wait`. The gateway's `/metrics` endpoint reports trace and
byte drops. To force upstream
failures and observe bounded retries plus export failure counters, start the
collector with `-fail-every 3`; `GET /stats` reports requests, accepted and
failed exports, and received spans. Configure the gateway with
`-upstream-retries 0` when using `-fail-every 3` if you want the collector's
503s to remain visible as final gateway export failures; otherwise transient
503 responses are retried. Use `-fail-every 1` to exhaust the default retry
limit and exercise the final failure counter.

`cmd/gatewaycheck` is a self-contained deterministic check. It runs the real
sampler and exporter with synthetic time, compares each decision and the
collected spans against a separately computed policy oracle, and checks
resource grouping, late-span rejection, overload counts, and peak residency:

```sh
go run ./cmd/gatewaycheck --seed 731 --traces 5000 --max-resident-traces 128
```
