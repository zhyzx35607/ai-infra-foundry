package analyzer

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
	"sort"
	"strings"
)

const FormatVersion = "go-scheduler-trace/v1"

// Event describes a normalized scheduler transition. Times are monotonic nanoseconds
// relative to the beginning of the trace. Supported types: create, runnable,
// run, block, wake, and end. A processor is required on run and may be -1 otherwise.
type Event struct {
	Time int64  `json:"time_ns"`
	G    uint64 `json:"goroutine"`
	Type string `json:"type"`
	P    int    `json:"processor,omitempty"`
}

type Diagnostic struct {
	Line      int    `json:"line"`
	Goroutine uint64 `json:"goroutine,omitempty"`
	Code      string `json:"code"`
	Message   string `json:"message"`
}
type Interval struct {
	Start     int64  `json:"start_ns"`
	End       int64  `json:"end_ns"`
	Duration  int64  `json:"duration_ns"`
	State     string `json:"state"`
	Processor *int   `json:"processor,omitempty"`
	Truncated bool   `json:"truncated,omitempty"`
}
type GoroutineSummary struct {
	Goroutine     uint64     `json:"goroutine"`
	RunnableNS    int64      `json:"runnable_ns"`
	RunningNS     int64      `json:"running_ns"`
	BlockedNS     int64      `json:"blocked_ns"`
	WakeupDelayNS int64      `json:"wakeup_delay_ns"`
	Intervals     []Interval `json:"intervals"`
}
type Attribution struct {
	RunnableDelayNS      int64                  `json:"runnable_delay_ns"`
	ExecutionNS          int64                  `json:"execution_ns"`
	BlockingNS           int64                  `json:"blocking_ns"`
	WakeupDelayNS        int64                  `json:"wakeup_delay_ns"`
	ProcessorUtilization []ProcessorUtilization `json:"processor_utilization"`
}
type ProcessorUtilization struct {
	Processor   int     `json:"processor"`
	BusyNS      int64   `json:"busy_ns"`
	Utilization float64 `json:"utilization"`
}
type Report struct {
	Format      string             `json:"format"`
	Version     string             `json:"version"`
	StartNS     int64              `json:"start_ns"`
	EndNS       int64              `json:"end_ns"`
	DurationNS  int64              `json:"duration_ns"`
	Goroutines  []GoroutineSummary `json:"goroutines"`
	Attribution Attribution        `json:"attribution"`
	Diagnostics []Diagnostic       `json:"diagnostics"`
}

type state struct {
	name      string
	since     int64
	processor int
}

// ReadEvents accepts the version header followed by JSONL Event objects. A strict
// scanner limit bounds memory consumed by any single input line.
func ReadEvents(r io.Reader) ([]Event, []Diagnostic, error) {
	s := bufio.NewScanner(r)
	s.Buffer(make([]byte, 4096), 1<<20)
	var events []Event
	var ds []Diagnostic
	line := 0
	header := false
	for s.Scan() {
		line++
		raw := strings.TrimSpace(s.Text())
		if raw == "" || strings.HasPrefix(raw, "#") {
			continue
		}
		if !header {
			var h struct {
				Format  string `json:"format"`
				Version string `json:"version"`
			}
			if err := json.Unmarshal([]byte(raw), &h); err != nil {
				return nil, ds, fmt.Errorf("line %d: invalid format header: %w", line, err)
			}
			if h.Format != "go-scheduler-trace" || h.Version != "1" {
				return nil, ds, fmt.Errorf("line %d: unsupported trace format/version %q/%q (supported: go-scheduler-trace/1)", line, h.Format, h.Version)
			}
			header = true
			continue
		}
		var e Event
		if err := json.Unmarshal([]byte(raw), &e); err != nil {
			ds = append(ds, Diagnostic{Line: line, Code: "malformed_event", Message: err.Error()})
			continue
		}
		if e.Time < 0 || e.G == 0 || !validType(e.Type) || (e.Type == "run" && e.P < 0) {
			ds = append(ds, Diagnostic{Line: line, Goroutine: e.G, Code: "invalid_event", Message: "event has invalid time, goroutine, type, or processor"})
			continue
		}
		events = append(events, e)
	}
	if err := s.Err(); err != nil {
		return nil, ds, fmt.Errorf("read trace: %w", err)
	}
	if !header {
		return nil, ds, fmt.Errorf("missing trace format header")
	}
	return events, ds, nil
}
func validType(t string) bool {
	switch t {
	case "create", "runnable", "run", "block", "wake", "end":
		return true
	}
	return false
}

func Analyze(events []Event, initial []Diagnostic) Report {
	ds := append([]Diagnostic(nil), initial...)
	// Preserve source order at equal timestamps. Diagnose source regressions before
	// chronological replay so sorting cannot conceal malformed per-goroutine order.
	for i := 1; i < len(events); i++ {
		if events[i].G == events[i-1].G && events[i].Time < events[i-1].Time {
			ds = append(ds, Diagnostic{Line: i + 1, Goroutine: events[i].G, Code: "time_regression", Message: "event time precedes prior event"})
		}
	}
	sort.SliceStable(events, func(i, j int) bool { return events[i].Time < events[j].Time })
	var start, end int64
	if len(events) > 0 {
		start = events[0].Time
		end = events[len(events)-1].Time
	}
	states := map[uint64]state{}
	sums := map[uint64]*GoroutineSummary{}
	procBusy := map[int]int64{}
	last := map[uint64]int64{}
	for i, e := range events {
		if e.Time < last[e.G] {
			ds = append(ds, Diagnostic{Line: i + 1, Goroutine: e.G, Code: "time_regression", Message: "event time precedes prior event"})
			continue
		}
		last[e.G] = e.Time
		sum := sums[e.G]
		st, ok := states[e.G]
		transition := func(to string, p int) { states[e.G] = state{name: to, since: e.Time, processor: p} }
		closeState := func(truncated bool) {
			if !ok {
				return
			}
			d := e.Time - st.since
			if d < 0 {
				return
			}
			var processor *int
			if st.name == "running" {
				p := st.processor
				processor = &p
			}
			iv := Interval{Start: st.since, End: e.Time, Duration: d, State: st.name, Processor: processor, Truncated: truncated}
			sum.Intervals = append(sum.Intervals, iv)
			switch st.name {
			case "runnable":
				sum.RunnableNS += d
			case "running":
				sum.RunningNS += d
				procBusy[st.processor] += d
			case "blocked":
				sum.BlockedNS += d
			case "wakeup":
				sum.WakeupDelayNS += d
			}
		}
		switch e.Type {
		case "create":
			if ok {
				ds = append(ds, Diagnostic{Line: i + 1, Goroutine: e.G, Code: "duplicate_create", Message: "goroutine created more than once"})
				continue
			}
			if sum == nil {
				sum = &GoroutineSummary{Goroutine: e.G}
				sums[e.G] = sum
			}
			transition("runnable", -1)
		case "runnable":
			if ok {
				closeState(false)
				if st.name == "blocked" {
					transition("wakeup", -1)
				} else {
					ds = append(ds, Diagnostic{Line: i + 1, Goroutine: e.G, Code: "unexpected_runnable", Message: "runnable event while goroutine already tracked"})
					transition("runnable", -1)
				}
			} else {
				if sum == nil {
					sum = &GoroutineSummary{Goroutine: e.G}
					sums[e.G] = sum
				}
				transition("runnable", -1)
			}
		case "wake":
			if !ok || st.name != "blocked" {
				ds = append(ds, Diagnostic{Line: i + 1, Goroutine: e.G, Code: "unexpected_wake", Message: "wake requires a blocked goroutine"})
				continue
			}
			closeState(false)
			transition("wakeup", -1)
		case "run":
			if !ok || (st.name != "runnable" && st.name != "wakeup") {
				ds = append(ds, Diagnostic{Line: i + 1, Goroutine: e.G, Code: "unexpected_run", Message: "run requires runnable or woken goroutine"})
				continue
			}
			closeState(false)
			transition("running", e.P)
		case "block":
			if !ok || st.name != "running" {
				ds = append(ds, Diagnostic{Line: i + 1, Goroutine: e.G, Code: "unexpected_block", Message: "block requires a running goroutine"})
				continue
			}
			closeState(false)
			transition("blocked", -1)
		case "end":
			if !ok {
				ds = append(ds, Diagnostic{Line: i + 1, Goroutine: e.G, Code: "unexpected_end", Message: "end requires a tracked goroutine"})
				continue
			}
			closeState(false)
			delete(states, e.G)
		}
	}
	openIDs := make([]uint64, 0, len(states))
	for g := range states {
		openIDs = append(openIDs, g)
	}
	sort.Slice(openIDs, func(i, j int) bool { return openIDs[i] < openIDs[j] })
	for _, g := range openIDs {
		st := states[g]
		sum := sums[g]
		var processor *int
		if st.name == "running" {
			p := st.processor
			processor = &p
		}
		iv := Interval{Start: st.since, End: end, Duration: end - st.since, State: st.name, Processor: processor, Truncated: true}
		if iv.Duration < 0 {
			iv.Duration = 0
			iv.End = iv.Start
		}
		sum.Intervals = append(sum.Intervals, iv)
		switch st.name {
		case "runnable":
			sum.RunnableNS += iv.Duration
		case "running":
			sum.RunningNS += iv.Duration
			procBusy[st.processor] += iv.Duration
		case "blocked":
			sum.BlockedNS += iv.Duration
		case "wakeup":
			sum.WakeupDelayNS += iv.Duration
		}
		ds = append(ds, Diagnostic{Line: len(events) + 1, Goroutine: g, Code: "truncated_sequence", Message: "trace ended before goroutine reached a terminal transition"})
	}
	out := make([]GoroutineSummary, 0, len(sums))
	var a Attribution
	for _, s := range sums {
		sort.Slice(s.Intervals, func(i, j int) bool { return s.Intervals[i].Start < s.Intervals[j].Start })
		out = append(out, *s)
		a.RunnableDelayNS += s.RunnableNS
		a.ExecutionNS += s.RunningNS
		a.BlockingNS += s.BlockedNS
		a.WakeupDelayNS += s.WakeupDelayNS
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Goroutine < out[j].Goroutine })
	procs := make([]int, 0, len(procBusy))
	for p := range procBusy {
		procs = append(procs, p)
	}
	sort.Ints(procs)
	for _, p := range procs {
		u := 0.0
		if end > start {
			u = float64(procBusy[p]) / float64(end-start)
		}
		a.ProcessorUtilization = append(a.ProcessorUtilization, ProcessorUtilization{Processor: p, BusyNS: procBusy[p], Utilization: u})
	}
	sort.Slice(ds, func(i, j int) bool {
		if ds[i].Line != ds[j].Line {
			return ds[i].Line < ds[j].Line
		}
		if ds[i].Goroutine != ds[j].Goroutine {
			return ds[i].Goroutine < ds[j].Goroutine
		}
		return ds[i].Code < ds[j].Code
	})
	return Report{Format: "go-scheduler-trace", Version: "1", StartNS: start, EndNS: end, DurationNS: end - start, Goroutines: out, Attribution: a, Diagnostics: ds}
}
