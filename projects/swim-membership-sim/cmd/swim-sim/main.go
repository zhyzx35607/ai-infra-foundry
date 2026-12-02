package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/zhyzx35607/ai-infra-foundry/projects/swim-membership-sim"
)

func main() {
	var c swim.Config
	var duration, interval, timeout, suspicion, delay time.Duration
	var fail string
	flag.IntVar(&c.Nodes, "nodes", 5, "node count")
	flag.Int64Var(&c.Seed, "seed", 1, "random seed")
	flag.DurationVar(&duration, "duration", 30*time.Second, "virtual run duration")
	flag.DurationVar(&interval, "probe-interval", time.Second, "probe interval")
	flag.DurationVar(&timeout, "probe-timeout", 500*time.Millisecond, "direct probe timeout")
	flag.DurationVar(&suspicion, "suspicion-timeout", 5*time.Second, "time before death declaration")
	flag.IntVar(&c.IndirectChecks, "indirect", 3, "indirect helpers")
	flag.Float64Var(&c.Loss, "loss", 0, "packet loss probability")
	flag.DurationVar(&delay, "max-delay", 0, "maximum seeded network delay")
	flag.StringVar(&fail, "fail", "", "failed node ID, optionally @duration")
	flag.Parse()
	c.Duration, c.ProbeInterval, c.ProbeTimeout, c.SuspicionTimeout, c.MaxDelay = duration, interval, timeout, suspicion, delay
	if fail != "" {
		id, at, ok := strings.Cut(fail, "@")
		when := time.Duration(0)
		if ok {
			var e error
			when, e = time.ParseDuration(at)
			if e != nil {
				fatal(e)
			}
		}
		c.Failures = map[string]time.Duration{id: when}
	}
	r, e := swim.Run(c)
	if e != nil {
		fatal(e)
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	if e = enc.Encode(r); e != nil {
		fatal(e)
	}
}
func fatal(e error) { fmt.Fprintln(os.Stderr, e); os.Exit(2) }
