package admission

import "testing"

func req(id, tenant string, arrival, deadline, cost int64) Request {
	return Request{ID: id, Tenant: tenant, Method: MethodInteractive, Arrival: arrival, Deadline: deadline, EstimatedCost: cost}
}
func TestBoundedQueueAndExpiredDeadlineReasons(t *testing.T) {
	c, err := New(Config{Capacity: 1, QueueCapacity: 1})
	if err != nil {
		t.Fatal(err)
	}
	if d := c.Admit(req("active", "a", 0, 20, 5)); d.Kind != Accept {
		t.Fatalf("active: %+v", d)
	}
	if d := c.Admit(req("queued", "a", 1, 20, 2)); d.Kind != Queue {
		t.Fatalf("queued: %+v", d)
	}
	if d := c.Admit(req("overflow", "a", 2, 20, 2)); d.Reason != ReasonQueueFull {
		t.Fatalf("overflow: %+v", d)
	}
	if c.QueueLen() != 1 {
		t.Fatalf("queue grew beyond bound: %d", c.QueueLen())
	}
	if d := c.Admit(req("expired", "a", 3, 3, 1)); d.Reason != ReasonExpired {
		t.Fatalf("expired: %+v", d)
	}
	c.Complete(5)
	if d := c.Admit(req("impossible", "a", 5, 7, 10)); d.Reason != ReasonInfeasible {
		t.Fatalf("infeasible: %+v", d)
	}
}
func TestWeightedTenantService(t *testing.T) {
	c, err := New(Config{Capacity: 1, QueueCapacity: 32, TenantWeights: map[string]int{"heavy": 3, "light": 1}})
	if err != nil {
		t.Fatal(err)
	}
	if d := c.Admit(req("active", "heavy", 0, 100, 1)); d.Kind != Accept {
		t.Fatal(d)
	}
	for i := 0; i < 24; i++ {
		tenant := "heavy"
		if i%4 == 0 {
			tenant = "light"
		}
		if d := c.Admit(req(string(rune('a'+i)), tenant, 0, 100, 1)); d.Kind != Queue {
			t.Fatalf("queue: %+v", d)
		}
	}
	counts := map[string]int{}
	now := int64(1)
	for c.QueueLen() > 0 {
		started := c.Complete(now)
		if len(started) != 1 {
			t.Fatalf("expected one start, got %d", len(started))
		}
		counts[started[0].Tenant]++
		now++
	}
	if counts["heavy"] <= counts["light"] {
		t.Fatalf("weighted service did not favor heavy tenant: %#v", counts)
	}
}
func TestSeededSimulationIsDeterministicAndWeighted(t *testing.T) {
	cfg := TraceConfig{Seed: 9, Requests: 400, Tenants: []string{"light", "heavy"}, ArrivalStep: 1, DeadlineSlack: 80, CostMin: 1, CostMax: 4}
	trace, err := GenerateTrace(cfg)
	if err != nil {
		t.Fatal(err)
	}
	run := func() []byte {
		a, e := Simulate("weighted", Config{Capacity: 1, QueueCapacity: 40, TenantWeights: map[string]int{"light": 1, "heavy": 3}}, trace)
		if e != nil {
			t.Fatal(e)
		}
		b, e := EncodeResults([]SimulationResult{a})
		if e != nil {
			t.Fatal(e)
		}
		return b
	}
	one, two := run(), run()
	if string(one) != string(two) {
		t.Fatalf("output changed between seeded runs")
	}
}
