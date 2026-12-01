// Command model-router replays a deterministic routing trace from JSON.
package main

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"time"

	router "model-router"
)

type step struct {
	AtMS    int64                 `json:"at_ms"`
	Event   *router.EndpointEvent `json:"event,omitempty"`
	Request *router.Request       `json:"request,omitempty"`
}

type trace struct {
	Providers []router.Provider `json:"providers"`
	Policy    router.Policy     `json:"policy"`
	Steps     []step            `json:"steps"`
}

type requestResult struct {
	Request  string          `json:"request"`
	Decision router.Decision `json:"decision"`
}

type report struct {
	Results          []requestResult `json:"results"`
	Requests         int             `json:"requests"`
	Selected         int             `json:"selected"`
	EstimatedCost    float64         `json:"estimated_cost"`
	EstimatedLatency int64           `json:"estimated_latency_ms"`
}

func main() {
	input := flag.String("trace", "-", "trace JSON file (default: stdin)")
	flag.Parse()
	if err := run(*input, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, "model-router:", err)
		os.Exit(1)
	}
}

func run(path string, output io.Writer) error {
	var source io.Reader = os.Stdin
	if path != "-" {
		f, err := os.Open(path)
		if err != nil {
			return err
		}
		defer f.Close()
		source = f
	}
	return runReader(source, output)
}

func runReader(source io.Reader, output io.Writer) error {
	dec := json.NewDecoder(source)
	dec.DisallowUnknownFields()
	var t trace
	if err := dec.Decode(&t); err != nil {
		return fmt.Errorf("decode trace: %w", err)
	}
	var extra any
	if err := dec.Decode(&extra); !errors.Is(err, io.EOF) {
		if err == nil {
			return errors.New("trace contains multiple JSON values")
		}
		return fmt.Errorf("decode trailing data: %w", err)
	}
	r, err := router.New(t.Providers, t.Policy)
	if err != nil {
		return fmt.Errorf("configure router: %w", err)
	}
	result := report{Results: make([]requestResult, 0)}
	var previousAt int64 = -1
	for i, s := range t.Steps {
		if s.AtMS < 0 || (s.Event == nil) == (s.Request == nil) {
			return fmt.Errorf("step %d must have a nonnegative at_ms and exactly one event or request", i)
		}
		if s.AtMS < previousAt {
			return fmt.Errorf("step %d timestamp is earlier than the preceding trace step", i)
		}
		previousAt = s.AtMS
		if s.Event != nil {
			event := *s.Event
			if event.At != 0 && event.At/time.Millisecond != time.Duration(s.AtMS) {
				return fmt.Errorf("step %d event at_ms conflicts with step timestamp", i)
			}
			event.At = time.Duration(s.AtMS) * time.Millisecond
			if err := r.ApplyEvent(event); err != nil {
				return fmt.Errorf("step %d event: %w", i, err)
			}
			continue
		}
		req := *s.Request
		d := r.Plan(req, time.Duration(s.AtMS)*time.Millisecond)
		result.Requests++
		if d.Selected != "" {
			result.Selected++
			for _, c := range d.Candidates {
				if c.Provider == d.Selected {
					result.EstimatedCost += c.Cost
					result.EstimatedLatency += int64(c.Latency / time.Millisecond)
					break
				}
			}
		}
		result.Results = append(result.Results, requestResult{Request: req.ID, Decision: d})
	}
	enc := json.NewEncoder(output)
	enc.SetIndent("", "  ")
	return enc.Encode(result)
}
