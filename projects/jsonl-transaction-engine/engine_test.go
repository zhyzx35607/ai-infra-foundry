package journal

import (
	"os"
	"path/filepath"
	"testing"
)

func TestBatchRecoveryIndexAndTornTail(t *testing.T) {
	path := filepath.Join(t.TempDir(), "events.jsonl")
	s, err := Open(path, Options{Durability: DurabilityAlways, IndexedFields: []string{"kind"}})
	if err != nil {
		t.Fatal(err)
	}
	if _, err = s.AppendBatch([]map[string]any{{"kind": "task", "n": 1}, {"kind": "task", "n": 2}}); err != nil {
		t.Fatal(err)
	}
	if got := len(s.Equal("kind", "task")); got != 2 {
		t.Fatalf("indexed query returned %d", got)
	}
	if err = s.Close(); err != nil {
		t.Fatal(err)
	}
	f, err := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0600)
	if err != nil {
		t.Fatal(err)
	}
	_, err = f.WriteString(`{"version":1,"tx":2,"records":[`)
	if err != nil {
		t.Fatal(err)
	}
	f.Close()
	s, err = Open(path, Options{IndexedFields: []string{"kind"}})
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	if n, _, _ := s.Stats(); n != 2 {
		t.Fatalf("recovered %d records", n)
	}
	if got := len(s.Range(2, 2)); got != 1 || s.Range(2, 2)[0].Seq != 2 {
		t.Fatalf("unexpected range query %v", s.Range(2, 2))
	}
}

func TestChecksumCorruptionFails(t *testing.T) {
	p := filepath.Join(t.TempDir(), "events.jsonl")
	s, err := Open(p, Options{})
	if err != nil {
		t.Fatal(err)
	}
	_, err = s.Append(map[string]any{"x": 1})
	if err != nil {
		t.Fatal(err)
	}
	s.Close()
	b, err := os.ReadFile(p)
	if err != nil {
		t.Fatal(err)
	}
	for i := range b {
		if b[i] == '1' {
			b[i] = '2'
			break
		}
	}
	if err = os.WriteFile(p, b, 0600); err != nil {
		t.Fatal(err)
	}
	if _, err = Open(p, Options{}); err == nil {
		t.Fatal("expected checksum corruption")
	}
}
