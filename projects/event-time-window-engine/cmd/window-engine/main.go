package main

import (
	"bufio"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"math/rand"
	"os"

	engine "github.com/zhyzx35607/ai-infra-foundry/projects/event-time-window-engine"
)

type input struct {
	Type           string  `json:"type"`
	Key            string  `json:"key"`
	EventTime      int64   `json:"event_time"`
	ProcessingTime int64   `json:"processing_time"`
	Value          float64 `json:"value"`
	Watermark      int64   `json:"watermark"`
}
type output struct {
	Type    string          `json:"type"`
	Result  any             `json:"result,omitempty"`
	Metrics *engine.Metrics `json:"metrics,omitempty"`
}

func main() {
	var size, slide, lateness int64
	var limit, seed, records, watermarkEvery int
	var policy string
	flag.Int64Var(&size, "size", 10, "window size in event-time units")
	flag.Int64Var(&slide, "slide", 10, "window slide in event-time units")
	flag.Int64Var(&lateness, "allowed-lateness", 0, "allowed lateness in event-time units")
	flag.IntVar(&limit, "max-windows-per-key", 10000, "maximum retained windows per key")
	flag.StringVar(&policy, "late-policy", "drop", "drop, side-output, or correction")
	flag.IntVar(&seed, "seed", 1, "seed for generated disorder workload")
	flag.IntVar(&records, "records", 0, "generate this many events instead of reading JSONL")
	flag.IntVar(&watermarkEvery, "watermark-every", 10, "advance a generated-workload watermark after this many shuffled events")
	flag.Parse()
	policies := map[string]engine.LatePolicy{"drop": engine.LateDrop, "side-output": engine.LateSideOutput, "correction": engine.LateCorrection}
	p, ok := policies[policy]
	if !ok {
		fatal(fmt.Errorf("unknown late policy %q", policy))
	}
	e, err := engine.New(engine.Config{Size: size, Slide: slide, AllowedLateness: lateness, MaxWindowsPerKey: limit, LatePolicy: p}, engine.Reducer[float64, float64]{Initial: func() float64 { return 0 }, Add: func(a, b float64) float64 { return a + b }})
	if err != nil {
		fatal(err)
	}
	writer := bufio.NewWriter(os.Stdout)
	defer writer.Flush()
	consume := func(in input) error {
		switch in.Type {
		case "", "event":
			out, err := e.Process(engine.Event[float64]{Key: in.Key, EventTime: in.EventTime, Value: in.Value}, in.ProcessingTime)
			if err != nil {
				return err
			}
			if out.Late != nil {
				return emit(writer, output{Type: "late", Result: out.Late})
			}
			for _, r := range out.Results {
				if err := emit(writer, output{Type: "correction", Result: r}); err != nil {
					return err
				}
			}
			return nil
		case "watermark":
			for _, r := range e.AdvanceWatermark(in.Watermark) {
				if err := emit(writer, output{Type: "window", Result: r}); err != nil {
					return err
				}
			}
			return nil
		case "snapshot":
			s := e.Snapshot()
			return emit(writer, output{Type: "snapshot", Result: s})
		default:
			return fmt.Errorf("unknown input type %q", in.Type)
		}
	}
	if records > 0 {
		if watermarkEvery <= 0 {
			fatal(fmt.Errorf("-watermark-every must be positive"))
		}
		rng := rand.New(rand.NewSource(int64(seed)))
		events := make([]input, records)
		for i := range events {
			events[i] = input{Type: "event", Key: fmt.Sprintf("key-%02d", i%4), EventTime: int64(i), ProcessingTime: int64(i), Value: 1}
		}
		rng.Shuffle(len(events), func(i, j int) { events[i], events[j] = events[j], events[i] })
		// A high timestamp starts the replay to make the subsequent shuffled
		// records exercise late handling once a completed window is observed.
		maxIndex := 0
		for i := 1; i < len(events); i++ {
			if events[i].EventTime > events[maxIndex].EventTime {
				maxIndex = i
			}
		}
		events[0], events[maxIndex] = events[maxIndex], events[0]
		cadence := watermarkEvery
		if cadence > records {
			cadence = 1
		}
		maxEventTime := int64(0)
		for i, in := range events {
			in.ProcessingTime = int64(i)
			if err := consume(in); err != nil {
				fatal(err)
			}
			if in.EventTime > maxEventTime {
				maxEventTime = in.EventTime
			}
			if (i+1)%cadence == 0 {
				if err := consume(input{Type: "watermark", Watermark: maxEventTime}); err != nil {
					fatal(err)
				}
			}
		}
		if err := consume(input{Type: "watermark", Watermark: saturatingAdd(saturatingAdd(int64(records), lateness), size)}); err != nil {
			fatal(err)
		}
	} else {
		dec := json.NewDecoder(os.Stdin)
		for {
			var in input
			err := dec.Decode(&in)
			if err == io.EOF {
				break
			}
			if err != nil {
				fatal(err)
			}
			if err := consume(in); err != nil {
				fatal(err)
			}
		}
	}
	m := e.Metrics()
	if err := emit(writer, output{Type: "metrics", Metrics: &m}); err != nil {
		fatal(err)
	}
}
func emit(w io.Writer, v output) error { return json.NewEncoder(w).Encode(v) }
func fatal(err error)                  { fmt.Fprintln(os.Stderr, err); os.Exit(2) }

func saturatingAdd(a, b int64) int64 {
	const maxInt64 = int64(^uint64(0) >> 1)
	const minInt64 = -maxInt64 - 1
	if b > 0 && a > maxInt64-b {
		return maxInt64
	}
	if b < 0 && a < minInt64-b {
		return minInt64
	}
	return a + b
}
