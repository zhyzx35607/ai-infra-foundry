package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"go-http-pool-simulator"
	"os"
	"strconv"
	"strings"
)

type sweepResult struct {
	MaxConns int             `json:"max_conns"`
	Metrics  poolsim.Metrics `json:"metrics"`
}

func main() {
	c := poolsim.Config{}
	flag.IntVar(&c.Requests, "requests", 1000, "request count")
	flag.IntVar(&c.Hosts, "hosts", 1, "host count")
	flag.IntVar(&c.MaxConns, "max-conns", 10, "connections per host")
	flag.Float64Var(&c.ArrivalRate, "arrival-rate", 100, "requests per time unit")
	flag.Float64Var(&c.ServiceMean, "service-mean", .05, "mean service time")
	flag.Float64Var(&c.Timeout, "timeout", 1, "queue timeout; zero disables")
	flag.Float64Var(&c.IdleTTL, "idle-ttl", 30, "idle connection lifetime")
	flag.Int64Var(&c.Seed, "seed", 1, "random seed")
	sweep := flag.String("sweep-max-conns", "", "comma-separated max-conns values to simulate")
	flag.Parse()
	if *sweep != "" {
		results := make([]sweepResult, 0)
		for _, value := range strings.Split(*sweep, ",") {
			n, err := strconv.Atoi(strings.TrimSpace(value))
			if err != nil {
				fmt.Fprintln(os.Stderr, "invalid sweep-max-conns value")
				os.Exit(2)
			}
			config := c
			config.MaxConns = n
			metrics, err := poolsim.Simulate(config)
			if err != nil {
				fmt.Fprintln(os.Stderr, err)
				os.Exit(2)
			}
			results = append(results, sweepResult{MaxConns: n, Metrics: metrics})
		}
		enc := json.NewEncoder(os.Stdout)
		enc.SetIndent("", "  ")
		if err := enc.Encode(results); err != nil {
			os.Exit(1)
		}
		return
	}
	m, e := poolsim.Simulate(c)
	if e != nil {
		fmt.Fprintln(os.Stderr, e)
		os.Exit(2)
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	if e = enc.Encode(m); e != nil {
		os.Exit(1)
	}
}
