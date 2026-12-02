package main

import (
	"bytes"
	"encoding/json"
	"testing"
)

func TestDeterministicJSON(t *testing.T) {
	in := `{"operation":"plan","microbatch":1,"memory_budget_bytes":24,"layers":[{"name":"a","shape":[8],"precision_bits":8},{"name":"b","shape":[8],"precision_bits":8},{"name":"c","shape":[8],"precision_bits":8}]}`
	var a, b bytes.Buffer
	if err := run(bytes.NewBufferString(in), &a); err != nil {
		t.Fatal(err)
	}
	if err := run(bytes.NewBufferString(in), &b); err != nil {
		t.Fatal(err)
	}
	if a.String() != b.String() {
		t.Fatalf("output is nondeterministic\n%s\n%s", a.String(), b.String())
	}
	var v map[string]any
	if err := json.Unmarshal(a.Bytes(), &v); err != nil {
		t.Fatal(err)
	}
}
