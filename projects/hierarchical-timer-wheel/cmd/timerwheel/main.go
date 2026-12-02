package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"math/rand"
	"os"
	"time"

	tw "github.com/zhyzx35607/ai-infra-foundry/projects/hierarchical-timer-wheel"
)

type report struct {
	Seed                int64            `json:"seed"`
	Scheduled           int              `json:"scheduled"`
	Cancelled           int              `json:"cancelled"`
	Expired             int              `json:"expired"`
	ElapsedNS           int64            `json:"elapsed_ns"`
	ThroughputPerSecond float64          `json:"throughput_per_second"`
	CascadeMoves        uint64           `json:"cascade_moves"`
	Ticks               uint64           `json:"ticks"`
	MaxBucketOccupancy  int              `json:"max_bucket_occupancy"`
	LatenessNS          map[string]int64 `json:"lateness_ns"`
	ExpiryOrder         []tw.TimerID     `json:"expiry_order"`
}

func main() {
	n := flag.Int("timers", 100000, "number of timers")
	seed := flag.Int64("seed", 1, "deterministic workload seed")
	flag.Parse()
	if *n < 1 {
		fatal("timers must be positive")
	}
	w, err := tw.New(tw.Config{Tick: time.Millisecond, Slots: []uint64{256, 64, 64, 64}})
	if err != nil {
		fatal(err.Error())
	}
	rng := rand.New(rand.NewSource(*seed))
	ids := make([]tw.TimerID, *n)
	for i := range ids {
		d := time.Duration(rng.Intn(60_000)+1) * time.Millisecond
		ids[i], err = w.Schedule(d)
		if err != nil {
			fatal(err.Error())
		}
	}
	cancelCount := 0
	for i := range ids {
		if rng.Intn(5) == 0 && w.Cancel(ids[i]) {
			cancelCount++
		}
	}
	start := time.Now()
	var expired []tw.Event
	for w.Len() > 0 {
		ev, e := w.Advance(time.Second)
		if e != nil {
			fatal(e.Error())
		}
		expired = append(expired, ev...)
	}
	elapsed := time.Since(start)
	var lateness []int64
	order := make([]tw.TimerID, len(expired))
	for i, e := range expired {
		lateness = append(lateness, int64(e.Lateness))
		order[i] = e.ID
	}
	sortInts(lateness)
	quantile := func(p float64) int64 {
		if len(lateness) == 0 {
			return 0
		}
		idx := int(float64(len(lateness)-1) * p)
		return lateness[idx]
	}
	s := w.Stats()
	r := report{Seed: *seed, Scheduled: *n, Cancelled: cancelCount, Expired: len(expired), ElapsedNS: elapsed.Nanoseconds(), ThroughputPerSecond: float64(len(expired)) / elapsed.Seconds(), CascadeMoves: s.CascadeMoves, Ticks: s.Ticks, MaxBucketOccupancy: s.MaxBucketOccupancy, LatenessNS: map[string]int64{"p50": quantile(.50), "p95": quantile(.95), "p99": quantile(.99), "max": latenessLast(lateness)}, ExpiryOrder: order}
	enc := json.NewEncoder(os.Stdout)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(r); err != nil {
		fatal(err.Error())
	}
}
func sortInts(a []int64) {
	for i := 1; i < len(a); i++ {
		v, j := a[i], i
		for j > 0 && a[j-1] > v {
			a[j] = a[j-1]
			j--
		}
		a[j] = v
	}
}
func latenessLast(a []int64) int64 {
	if len(a) == 0 {
		return 0
	}
	return a[len(a)-1]
}
func fatal(s string) { fmt.Fprintln(os.Stderr, s); os.Exit(2) }
