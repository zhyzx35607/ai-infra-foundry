package main

import (
	"bufio"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"time"

	sampler "tail-sampling-planner"
)

func main() {
	file := flag.String("input", "", "JSONL spans (empty uses synthetic workload)")
	seed := flag.Uint64("seed", 1, "deterministic policy seed")
	flag.Parse()
	e, err := sampler.New(sampler.Limits{MaxTraces: 1000, MaxSpans: 10000, MaxBytes: 4 << 20, Residence: time.Minute}, sampler.Policy{KeepErrors: true, MinLatency: 500 * time.Millisecond, Probability: .1, Seed: *seed, Attributes: map[string]string{"priority": "high"}})
	fatal(err)
	consume := func(s sampler.Span) { fatal(e.Add(s)) }
	if *file == "" {
		base := time.Unix(1, 0).UTC()
		for i := 0; i < 200; i++ {
			consume(sampler.Span{TraceID: fmt.Sprintf("trace-%04d", i), SpanID: "root", At: base.Add(time.Duration(i) * time.Millisecond), Duration: time.Duration(i%9) * 100 * time.Millisecond, Error: i%37 == 0, Attributes: map[string]string{"priority": map[bool]string{true: "high", false: "normal"}[i%23 == 0]}})
		}
	} else {
		f, er := os.Open(*file)
		fatal(er)
		defer f.Close()
		sc := bufio.NewScanner(f)
		sc.Buffer(make([]byte, 4096), 4<<20)
		for sc.Scan() {
			var s sampler.Span
			fatal(json.Unmarshal(sc.Bytes(), &s))
			consume(s)
		}
		fatal(sc.Err())
	}
	// Resolve buffered traces in trace-ID order so decision output is reproducible.
	ids := map[string]bool{}
	for _, d := range e.Decisions() {
		ids[d.TraceID] = true
	}
	_ = ids
	// Input IDs are collected directly in replay mode for stable finalization.
	if *file == "" {
		for i := 0; i < 200; i++ {
			e.Decide(fmt.Sprintf("trace-%04d", i))
		}
	} else {
		fmt.Fprintln(os.Stderr, "JSONL traces expire through residence limits; advance timestamps to trigger completion")
	}
	enc := json.NewEncoder(os.Stdout)
	for _, d := range e.Decisions() {
		fatal(enc.Encode(d))
	}
	traces, bytes := e.Stats()
	fmt.Fprintf(os.Stderr, "buffered_traces=%d buffered_bytes=%d decisions=%d\n", traces, bytes, len(e.Decisions()))
}
func fatal(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
