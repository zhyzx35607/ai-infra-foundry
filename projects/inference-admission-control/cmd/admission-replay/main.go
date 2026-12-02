package main

import (
	"fmt"
	"inference-admission-control"
	"os"
)

func main() {
	if len(os.Args) != 2 {
		fmt.Fprintln(os.Stderr, "usage: admission-replay TRACE.jsonl")
		os.Exit(2)
	}
	f, err := os.Open(os.Args[1])
	if err != nil {
		fatal(err)
	}
	defer f.Close()
	trace, err := admission.ReadJSONL(f)
	if err != nil {
		fatal(err)
	}
	engine, err := admission.New(trace.Config)
	if err != nil {
		fatal(err)
	}
	decisions, snapshot, err := engine.Replay(trace.Requests)
	if err != nil {
		fatal(err)
	}
	if err = admission.WriteReport(os.Stdout, decisions, snapshot); err != nil {
		fatal(err)
	}
}
func fatal(err error) { fmt.Fprintln(os.Stderr, err); os.Exit(1) }
