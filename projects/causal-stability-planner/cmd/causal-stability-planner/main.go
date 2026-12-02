package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"

	"causal-stability-planner"
)

const maxSnapshotBytes = 1 << 20

func main() {
	input := flag.String("input", "-", "snapshot JSON file, or - for stdin")
	flag.Parse()
	var r io.Reader = os.Stdin
	if *input != "-" {
		f, err := os.Open(*input)
		if err != nil {
			fail(err)
		}
		defer f.Close()
		r = f
	}
	data, err := io.ReadAll(io.LimitReader(r, maxSnapshotBytes+1))
	if err != nil {
		fail(err)
	}
	if len(data) > maxSnapshotBytes {
		fail(errors.New("snapshot exceeds 1 MiB limit"))
	}
	var snapshot planner.Snapshot
	dec := json.NewDecoder(bytes.NewReader(data))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&snapshot); err != nil {
		fail(fmt.Errorf("decode snapshot: %w", err))
	}
	if err := dec.Decode(&struct{}{}); err != io.EOF {
		fail(errors.New("snapshot must contain exactly one JSON value"))
	}
	result, err := planner.Compute(snapshot)
	if err != nil {
		fail(err)
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	if err := enc.Encode(result); err != nil {
		fail(err)
	}
}

func fail(err error) { fmt.Fprintln(os.Stderr, err); os.Exit(2) }
