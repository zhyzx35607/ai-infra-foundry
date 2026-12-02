package main

import (
	"bufio"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"sort"

	quantile "quantile-aggregation-service"
)

type record struct {
	Type              string               `json:"type"`
	Workload          quantile.Workload    `json:"workload"`
	Config            quantile.Config      `json:"config"`
	Quantile          float64              `json:"quantile"`
	Estimate          float64              `json:"estimate"`
	Exact             float64              `json:"exact"`
	ObservedRankError float64              `json:"observed_rank_error"`
	Diagnostics       quantile.Diagnostics `json:"diagnostics"`
}

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(2)
	}
}

func run() error {
	flags := flag.NewFlagSet("quantile-replay", flag.ContinueOnError)
	count := flags.Int("count", 10000, "number of observations")
	seed := flags.Int64("seed", 1, "deterministic RNG seed")
	partitions := flags.Int("partitions", 8, "partition count")
	skew := flags.Float64("skew", 0, "fraction of observations forced to partition zero")
	distribution := flags.String("distribution", "uniform", "uniform or skewed values")
	capacity := flags.Int("centroids", 128, "maximum retained centroids per summary")
	orders := flags.String("orders", "forward,reverse,balanced", "comma-separated merge orders")
	quantiles := flags.String("quantiles", "0.5,0.9,0.99", "comma-separated quantiles")
	if err := flags.Parse(os.Args[1:]); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return fmt.Errorf("unexpected arguments")
	}
	cfg := quantile.Config{MaxCentroids: *capacity}
	if err := cfg.Validate(); err != nil {
		return err
	}
	work := quantile.Workload{Seed: *seed, Count: *count, Partitions: *partitions, Skew: *skew, Distribution: *distribution}
	parts, err := quantile.Generate(work)
	if err != nil {
		return err
	}
	all := make([]float64, 0, *count)
	for _, p := range parts {
		all = append(all, p...)
	}
	if len(all) == 0 {
		return fmt.Errorf("replay requires count greater than zero")
	}
	qs, err := parseFloats(*quantiles)
	if err != nil {
		return err
	}
	ordersList := split(*orders)
	writer := bufio.NewWriter(os.Stdout)
	defer writer.Flush()
	for _, order := range ordersList {
		work.MergeOrder = order
		summary, err := quantile.MergePartitions(parts, cfg, order)
		if err != nil {
			return err
		}
		for _, q := range qs {
			estimate, _, err := summary.Quantile(q)
			if err != nil {
				return err
			}
			exact, err := quantile.ExactNearestRank(all, q)
			if err != nil {
				return err
			}
			row := record{Type: "quantile", Workload: work, Config: cfg, Quantile: q, Estimate: estimate, Exact: exact, ObservedRankError: quantile.ObservedRankError(all, estimate, q), Diagnostics: summary.Diagnostics()}
			enc := json.NewEncoder(writer)
			if err := enc.Encode(row); err != nil {
				return err
			}
		}
	}
	return writer.Flush()
}

func split(v string) []string {
	var out []string
	start := 0
	for i := 0; i <= len(v); i++ {
		if i == len(v) || v[i] == ',' {
			if i > start {
				out = append(out, v[start:i])
			}
			start = i + 1
		}
	}
	return out
}
func parseFloats(v string) ([]float64, error) {
	parts := split(v)
	out := make([]float64, 0, len(parts))
	for _, p := range parts {
		var q float64
		if _, err := fmt.Sscan(p, &q); err != nil || q < 0 || q > 1 {
			return nil, fmt.Errorf("invalid quantile %q", p)
		}
		out = append(out, q)
	}
	if len(out) == 0 {
		return nil, fmt.Errorf("at least one quantile is required")
	}
	sort.Float64s(out)
	return out, nil
}
