package main

import (
	hlc "causal-clock-lab"
	"encoding/json"
	"flag"
	"fmt"
	"os"
)

func main() {
	seed := flag.Uint64("seed", 1, "deterministic scenario seed")
	flag.Parse()
	_ = seed
	s, e := hlc.NewSimulator([]string{"alpha", "beta"}, 5)
	if e != nil {
		fail(e)
	}
	// Deterministic fixture includes message delivery after a wall jump and a skew rejection.
	for _, a := range []hlc.Action{{At: 100, Node: "alpha", Kind: "tick"}, {At: 100, Node: "beta", Kind: "tick"}, {At: 102, Node: "beta", Kind: "merge", Message: 0}, {At: 100, Node: "alpha", Kind: "jump", Jump: -20}, {At: 102, Node: "alpha", Kind: "tick"}, {At: 120, Node: "beta", Kind: "merge", Message: 2}, {At: 102, Node: "alpha", Kind: "jump", Jump: 100}, {At: 202, Node: "alpha", Kind: "tick"}, {At: 120, Node: "beta", Kind: "merge", Message: 3}} {
		s.Add(a)
	}
	events, e := s.Run()
	if e != nil {
		fail(e)
	}
	w := json.NewEncoder(os.Stdout)
	w.SetIndent("", "  ")
	fmt.Println("ordered trace:")
	if e = w.Encode(hlc.Ordered(events)); e != nil {
		fail(e)
	}
	for _, n := range []string{"alpha", "beta"} {
		var prev hlc.Timestamp
		first := true
		for _, v := range events {
			if v.Node == n && (v.Kind == "tick" || v.Kind == "merge") && v.Outcome == "ok" {
				if !first && v.Value.Compare(prev) <= 0 {
					fail(fmt.Errorf("monotonicity violation at %s", n))
				}
				prev = v.Value
				first = false
			}
		}
	}
	skewRejected := false
	for _, v := range events {
		if v.Kind == "merge" && v.Outcome != "ok" {
			skewRejected = true
		}
	}
	fmt.Printf("diagnostics: local monotonicity=ok; merges=recorded; skew-limit rejection=%t\n", skewRejected)
}
func fail(e error) { fmt.Fprintln(os.Stderr, e); os.Exit(1) }
