package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"time"

	cache "http-cache-semantics"
)

type input struct {
	Request  cache.Request  `json:"request"`
	Response cache.Response `json:"response"`
	Now      time.Time      `json:"now"`
	Shared   bool           `json:"shared"`
}

func main() {
	scanner := bufio.NewScanner(os.Stdin)
	scanner.Buffer(make([]byte, 4096), 1<<20)
	w := bufio.NewWriter(os.Stdout)
	defer w.Flush()
	enc := json.NewEncoder(w)
	for line := 1; scanner.Scan(); line++ {
		var in input
		if err := json.Unmarshal(scanner.Bytes(), &in); err != nil {
			fmt.Fprintf(os.Stderr, "line %d: %v\n", line, err)
			os.Exit(1)
		}
		if in.Now.IsZero() {
			in.Now = time.Now()
		}
		if err := enc.Encode(cache.Evaluate(in.Request, in.Response, in.Now, in.Shared)); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
	}
	if err := scanner.Err(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
