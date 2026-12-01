package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	replay "github.com/zhyzx35607/ai-infra-foundry/projects/http-trace-replayer"
)

func main() {
	trace := flag.String("trace", "", "versioned JSONL trace file")
	target := flag.String("target", "", "target base URL")
	concurrency := flag.Int("concurrency", 1, "maximum in-flight requests")
	rate := flag.Float64("rate", 0, "maximum dispatch rate in requests/second (0 disables)")
	virtual := flag.Bool("virtual-time", false, "ignore recorded delays and dispatch immediately")
	budget := flag.Int("max-requests", 0, "maximum trace requests to dispatch")
	timeout := flag.Duration("timeout", 30*time.Second, "per-request timeout")
	ignore := flag.String("ignore-headers", "date,server,content-length", "comma-separated response headers ignored in comparisons")
	out := flag.String("report", "-", "report path or - for stdout")
	flag.Parse()
	if *trace == "" || *target == "" {
		fmt.Fprintln(os.Stderr, "-trace and -target are required")
		os.Exit(2)
	}
	events, err := loadEvents(*trace)
	if err != nil {
		fatal(err)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	report, err := replay.Replay(ctx, events, replay.Options{Target: *target, Concurrency: *concurrency, RequestsPerSecond: *rate, VirtualTime: *virtual, MaxRequests: *budget, Timeout: *timeout, IgnoreHeaders: split(*ignore)})
	if err != nil {
		fatal(err)
	}
	var w *os.File
	if *out == "-" {
		w = os.Stdout
	} else {
		w, err = os.Create(*out)
		if err != nil {
			fatal(err)
		}
		defer w.Close()
	}
	enc := json.NewEncoder(w)
	enc.SetIndent("", "  ")
	if err = enc.Encode(report); err != nil {
		fatal(err)
	}
	if report.Failed > 0 {
		os.Exit(1)
	}
}
func loadEvents(path string) ([]replay.Event, error) {
	reqs, err := replay.LoadTrace(path, replay.DefaultMaxBodyBytes)
	if err != nil {
		return nil, err
	}
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close() // Requests are the supported core trace form; expected responses are optional extensions.
	_ = reqs
	return replay.ReadEvents(f, replay.DefaultMaxBodyBytes)
}
func split(s string) []string {
	if strings.TrimSpace(s) == "" {
		return nil
	}
	p := strings.Split(s, ",")
	for i := range p {
		p[i] = strings.TrimSpace(p[i])
	}
	return p
}
func fatal(err error) { fmt.Fprintln(os.Stderr, err); os.Exit(2) }
