package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"math/rand"
	"sort"
	"time"

	sampler "otel-tail-sampler"
)

type summary struct {
	Seed                 int64 `json:"seed"`
	Traces               int   `json:"traces"`
	Spans                int   `json:"spans"`
	Kept                 int   `json:"kept_traces"`
	Dropped              int   `json:"dropped_traces"`
	DecisionLatencyUS    int64 `json:"decision_latency_us"`
	BufferHighWaterBytes int64 `json:"buffer_high_water_bytes"`
	RetainedDistribution []int `json:"retained_span_distribution"`
}

func main() {
	seed := flag.Int64("seed", 335, "PRNG seed")
	n := flag.Int("traces", 10000, "trace count")
	max := flag.Int("spans-per-trace", 6, "maximum spans per trace")
	flag.Parse()
	rng := rand.New(rand.NewSource(*seed))
	counts := make([]int, *n)
	kept := 0
	dist := []int{}
	var decisionUS int64
	var high int64
	cfg := sampler.Config{MaxTraces: *n + 1, MaxBytes: 256 << 20, MaxTraceBytes: 1 << 20, TraceTimeout: time.Hour, KeepErrors: true, SampleRate: .05, Seed: uint64(*seed)}
	s, err := sampler.New(cfg, nil)
	if err != nil {
		panic(err)
	}
	s.SetDecisionHook(func(d sampler.Decision) {
		if d.Keep {
			kept++
			dist = append(dist, d.Spans)
		}
	})
	for i := 0; i < *n; i++ {
		counts[i] = 1 + rng.Intn(*max)
	}
	// Workloads are reported from generator metadata; ingest encoded input in the sampler.
	for i, count := range counts {
		spans := make([][]byte, 0, count)
		for j := 0; j < count; j++ {
			status := uint64(0)
			if j == 0 && rng.Intn(10) == 0 {
				status = 2
			}
			spans = append(spans, makeSpan(i, j, status))
		}
		start := time.Now()
		_ = s.Ingest(makeReq(spans...))
		elapsed := time.Since(start).Microseconds()
		decisionUS += elapsed
		m := s.Metrics().Snapshot()
		if m.BufferedBytes > high {
			high = m.BufferedBytes
		}
	}
	_ = s.Shutdown(context.Background())
	sort.Ints(dist)
	m := s.Metrics().Snapshot()
	out := summary{Seed: *seed, Traces: *n, Spans: int(m.Received), Kept: kept, Dropped: *n - kept, DecisionLatencyUS: decisionUS, BufferHighWaterBytes: high, RetainedDistribution: dist}
	b, _ := json.Marshal(out)
	fmt.Println(string(b))
}
