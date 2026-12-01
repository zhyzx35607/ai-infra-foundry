package hlc

import (
	"errors"
	"testing"
)

func TestMergeMonotonicSerializationAndSkew(t *testing.T) {
	wall := uint64(100)
	c, _ := New("a", func() uint64 { return wall }, 10)
	a, e := c.Tick()
	if e != nil {
		t.Fatal(e)
	}
	wall = 100
	b, e := c.Tick()
	if e != nil || b.Compare(a) <= 0 {
		t.Fatalf("backward wall broke monotonicity: %v %v", b, e)
	}
	r := Timestamp{105, 7, "b"}
	m, e := c.Merge(r)
	if e != nil || m.Physical != 105 || m.Counter != 8 {
		t.Fatalf("merge: %+v %v", m, e)
	}
	if got, e := Parse(m.String()); e != nil || got != m {
		t.Fatalf("roundtrip: %+v %v", got, e)
	}
	if _, e = Parse("01:0:a"); e == nil {
		t.Fatal("accepted noncanonical timestamp")
	}
	if _, e = c.Merge(Timestamp{111, 0, "b"}); !errors.Is(e, ErrSkew) {
		t.Fatalf("expected explicit skew outcome: %v", e)
	}
}
