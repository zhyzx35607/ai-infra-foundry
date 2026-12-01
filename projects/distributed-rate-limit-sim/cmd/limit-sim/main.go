package main

import (
	"bufio"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"os"

	sim "distributed-rate-limit-sim"
)

func main() {
	input := flag.String("input", "-", "JSONL scenario file, or - for stdin")
	flag.Parse()
	var in io.Reader = os.Stdin
	if *input != "-" {
		f, err := os.Open(*input)
		if err != nil {
			fatal(err)
		}
		defer f.Close()
		in = f
	}
	scanner := bufio.NewScanner(in)
	scanner.Buffer(make([]byte, 4096), 4*1024*1024)
	enc := json.NewEncoder(os.Stdout)
	for line := 1; scanner.Scan(); line++ {
		var s sim.Scenario
		if err := json.Unmarshal(scanner.Bytes(), &s); err != nil {
			fatal(fmt.Errorf("line %d: %w", line, err))
		}
		r, err := sim.Simulate(s)
		if err != nil {
			fatal(fmt.Errorf("line %d: %w", line, err))
		}
		if err := enc.Encode(r); err != nil {
			fatal(err)
		}
	}
	if err := scanner.Err(); err != nil {
		fatal(err)
	}
}
func fatal(err error) { fmt.Fprintln(os.Stderr, err); os.Exit(2) }
