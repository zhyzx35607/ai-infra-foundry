package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"go-http-pool-simulator"
	"os"
)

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
	flag.Parse()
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
