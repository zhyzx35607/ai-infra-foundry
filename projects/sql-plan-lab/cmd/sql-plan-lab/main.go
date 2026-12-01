package main

import (
	"flag"
	"fmt"
	"os"
	"strings"

	planner "sql-plan-lab"
)

func main() {
	seed := flag.Int64("seed", 42, "synthetic catalog seed")
	benchmark := flag.Int("bench", 0, "plan the query this many times")
	flag.Parse()
	sql := strings.Join(flag.Args(), " ")
	if sql == "" {
		fmt.Fprintln(os.Stderr, "usage: sql-plan-lab [flags] 'SELECT ...'")
		os.Exit(2)
	}
	p := planner.New(planner.SyntheticCatalog(*seed))
	for i := 0; i < max(1, *benchmark); i++ {
		plan, err := p.Plan(sql)
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		if *benchmark == 0 {
			fmt.Print(plan.Explain())
		} else if i == 0 {
			fmt.Print(plan.Explain())
		}
	}
}
