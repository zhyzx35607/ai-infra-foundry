package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"sort"

	"example.com/go-scheduler-trace-analyzer"
)

func main() {
	input := flag.String("input", "-", "trace JSONL path, or - for stdin")
	text := flag.Bool("text", false, "print compact delayed-goroutine summary")
	top := flag.Int("top", 10, "maximum delayed goroutines in text output")
	flag.Parse()
	var f *os.File
	var err error
	if *input == "-" {
		f = os.Stdin
	} else {
		f, err = os.Open(*input)
		if err != nil {
			fatal(err)
		}
		defer f.Close()
	}
	events, ds, err := analyzer.ReadEvents(f)
	if err != nil {
		fatal(err)
	}
	r := analyzer.Analyze(events, ds)
	if *text {
		gs := append([]analyzer.GoroutineSummary(nil), r.Goroutines...)
		sort.Slice(gs, func(i, j int) bool {
			a := gs[i].RunnableNS + gs[i].WakeupDelayNS
			b := gs[j].RunnableNS + gs[j].WakeupDelayNS
			if a != b {
				return a > b
			}
			return gs[i].Goroutine < gs[j].Goroutine
		})
		n := *top
		if n < 0 {
			n = 0
		}
		if n > len(gs) {
			n = len(gs)
		}
		fmt.Printf("trace %d ns, %d goroutines, %d diagnostics\n", r.DurationNS, len(gs), len(r.Diagnostics))
		for _, g := range gs[:n] {
			fmt.Printf("g%d runnable=%dns wakeup=%dns running=%dns blocked=%dns\n", g.Goroutine, g.RunnableNS, g.WakeupDelayNS, g.RunningNS, g.BlockedNS)
		}
		return
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	if err := enc.Encode(r); err != nil {
		fatal(err)
	}
}
func fatal(err error) { fmt.Fprintln(os.Stderr, "trace-analyzer:", err); os.Exit(2) }
