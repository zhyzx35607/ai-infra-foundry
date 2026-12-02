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

func TestQueueingAndIdleExpiry(t *testing.T) {
	c := Config{Requests: 2, Hosts: 1, MaxConns: 1, ArrivalRate: 1e100, ServiceMean: 1, Timeout: 0, IdleTTL: 0, Seed: 7}
	m, err := Simulate(c)
	if err != nil {
		t.Fatal(err)
	}
	if m.Completed != 2 || m.QueueDelayP95 <= 0 || m.Utilization <= 0 || m.Utilization > 1 || m.Evicted == 0 {
		t.Fatalf("queueing or expiry accounting incorrect: %+v", m)
	}
}
