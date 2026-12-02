package poolsim

import "testing"

func TestDeterministicAndAccounting(t *testing.T) {
	c := Config{Requests: 500, Hosts: 2, MaxConns: 3, ArrivalRate: 50, ServiceMean: .1, Timeout: .5, IdleTTL: 2, Seed: 42}
	a, e := Simulate(c)
	if e != nil {
		t.Fatal(e)
	}
	b, e := Simulate(c)
	if e != nil {
		t.Fatal(e)
	}
	if a != b {
		t.Fatalf("results differ: %+v %+v", a, b)
	}
	if !a.LifecycleBalanced {
		t.Fatalf("unbalanced: %+v", a)
	}
}
