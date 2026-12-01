package planner

import (
	"strings"
	"testing"
)

func TestSelectiveFilterChoosesIndexAndExplainIsDeterministic(t *testing.T) {
	p := New(SyntheticCatalog(42))
	q := "SELECT id FROM customers WHERE customers.region = 'west'"
	a, e := p.Plan(q)
	if e != nil {
		t.Fatal(e)
	}
	b, e := p.Plan(q)
	if e != nil {
		t.Fatal(e)
	}
	if a.Explain() != b.Explain() {
		t.Fatal("explain output changed for identical input")
	}
	if !strings.Contains(a.Explain(), "IndexLookup rows") {
		t.Fatalf("expected index lookup, got\n%s", a.Explain())
	}
}
func TestMultiwayJoinUsesCheapestConnectedOrder(t *testing.T) {
	p := New(SyntheticCatalog(42))
	q := "SELECT customers.id FROM customers JOIN orders ON customers.id = orders.customer_id JOIN lineitems ON orders.id = lineitems.order_id WHERE customers.region = 'west'"
	plan, err := p.Plan(q)
	if err != nil {
		t.Fatal(err)
	}
	out := plan.Explain()
	if !strings.Contains(out, "HashJoin") {
		t.Fatalf("expected joins, got %s", out)
	}
	if strings.Count(out, "HashJoin") != 2 {
		t.Fatalf("expected 2 joins, got %s", out)
	}
	if !strings.Contains(out, "lowest estimated cost among connected join orders") {
		t.Fatalf("missing selection rationale: %s", out)
	}
}
func TestParserRejectsNonEquijoin(t *testing.T) {
	_, err := Parse("SELECT a.id FROM a JOIN b ON a.id > b.id")
	if err == nil {
		t.Fatal("expected non-equijoin rejection")
	}
}
