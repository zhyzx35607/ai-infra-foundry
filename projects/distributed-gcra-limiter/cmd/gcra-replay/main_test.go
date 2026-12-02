package main

import (
	"bytes"
	"encoding/json"
	"os"
	"testing"
	"time"
)

func TestReplayIsStableAndReportsBoundaries(t *testing.T) {
	traffic, err := os.ReadFile("../../fixtures/traffic-v1.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	args := []string{"--policy", "standard:2:2"}
	var first, second bytes.Buffer
	if err := run(args, bytes.NewReader(traffic), &first); err != nil {
		t.Fatal(err)
	}
	if err := run(args, bytes.NewReader(traffic), &second); err != nil {
		t.Fatal(err)
	}
	if first.String() != second.String() {
		t.Fatal("repeated replay output differs")
	}
	var rows []output
	dec := json.NewDecoder(bytes.NewReader(first.Bytes()))
	for dec.More() {
		var row output
		if err := dec.Decode(&row); err != nil {
			t.Fatal(err)
		}
		rows = append(rows, row)
	}
	if len(rows) != 5 || !rows[0].Allowed || !rows[1].Allowed || rows[2].Allowed || rows[2].RetryAfter != 500*time.Millisecond || !rows[3].Allowed || !rows[4].Allowed {
		t.Fatalf("unexpected decisions: %+v", rows)
	}
}

func TestComparisonRunsEachPolicyAgainstSameTraffic(t *testing.T) {
	traffic := []byte("{\"version\":1,\"key\":\"k\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n{\"version\":1,\"key\":\"k\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n")
	var result bytes.Buffer
	if err := run([]string{"--policy", "tight:1:1", "--policy", "wide:1:2"}, bytes.NewReader(traffic), &result); err != nil {
		t.Fatal(err)
	}
	var rows []output
	dec := json.NewDecoder(&result)
	for dec.More() {
		var row output
		if err := dec.Decode(&row); err != nil {
			t.Fatal(err)
		}
		rows = append(rows, row)
	}
	if len(rows) != 4 || rows[2].Allowed || !rows[3].Allowed {
		t.Fatalf("policy comparison mismatch: %+v", rows)
	}
}
