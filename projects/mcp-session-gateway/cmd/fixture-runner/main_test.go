package main

import (
	"bytes"
	"encoding/json"
	"os"
	"testing"
)

func TestFixturesProduceDeterministicScenarios(t *testing.T) {
	data, err := os.ReadFile("../../fixtures/scenarios.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	fixtures, err := readFixtures(bytes.NewReader(data))
	if err != nil {
		t.Fatal(err)
	}
	seen := make(map[string]bool)
	for _, item := range fixtures {
		first, err := run(item)
		if err != nil {
			t.Fatal(err)
		}
		second, err := run(item)
		if err != nil {
			t.Fatal(err)
		}
		firstJSON, _ := json.Marshal(first)
		secondJSON, _ := json.Marshal(second)
		if !bytes.Equal(firstJSON, secondJSON) {
			t.Errorf("%s output is nondeterministic", item.Name)
		}
		if item.Name == "acknowledged-gap" {
			seen["acknowledged-gap"] = first.Steps[len(first.Steps)-1].Gap
		}
		if item.Name == "disconnect-replay" {
			seen["disconnect-replay"] = first.Steps[len(first.Steps)-1].Count == 1
		}
		if item.Name == "buffer-overflow" {
			seen["buffer-overflow"] = first.Steps[2].Error == "session event buffer is full"
		}
		if item.Name == "cancellation" {
			seen["cancellation"] = first.Steps[0].Error == "context canceled"
		}
		if item.Name == "upstream-failure" {
			seen["upstream-failure"] = first.Steps[0].Error == "fixture upstream failure"
		}
	}
	for _, scenario := range []string{"acknowledged-gap", "disconnect-replay", "buffer-overflow", "cancellation", "upstream-failure"} {
		if !seen[scenario] {
			t.Errorf("scenario %q did not produce expected output", scenario)
		}
	}
}
