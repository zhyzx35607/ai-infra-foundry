package auditor

import (
	"strings"
	"testing"
)

func TestParseAndAudit(t *testing.T) {
	limits := DefaultLimits()
	nodes, err := LoadDirectories([]string{"testdata/valid/node-b", "testdata/valid/node-a"}, limits)
	if err != nil {
		t.Fatal(err)
	}
	r := Audit(nodes)
	if !r.OK || len(r.Diagnostics) != 0 {
		t.Fatalf("unexpected report: %+v", r)
	}
	nodes, err = LoadDirectories([]string{"testdata/divergent/node-a", "testdata/divergent/node-b"}, limits)
	if err != nil {
		t.Fatal(err)
	}
	r = Audit(nodes)
	if r.OK || len(r.Diagnostics) != 1 || r.Diagnostics[0].Code != "committed_prefix_conflict" || len(r.Diagnostics[0].Sources) != 2 {
		t.Fatalf("unexpected conflict: %+v", r)
	}
}
func TestBoundedAndTypedParsing(t *testing.T) {
	limits := DefaultLimits()
	limits.MaxLineBytes = 20
	if _, err := ParseLog(strings.NewReader(`{"index":1,"term":1,"type":"a very long type"}`), "log", limits); err == nil {
		t.Fatal("expected line size rejection")
	}
	limits = DefaultLimits()
	if _, err := ParseLog(strings.NewReader("{bad}\n"), "log", limits); err == nil {
		t.Fatal("expected malformed JSON rejection")
	}
	if _, err := ParseSnapshot(strings.NewReader(`{"last_included_index":2,"last_included_term":1,"commit_index":1}`), "snapshot", limits); err == nil {
		t.Fatal("expected invalid commit bound")
	}
}
