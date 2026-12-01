package simulator

import (
	"encoding/json"
	"reflect"
	"testing"
)

func TestSeededReplayAndPartitionOvershoot(t *testing.T) {
	s := Scenario{Seed: 42, Duration: 100, Replicas: 1, Clients: 3, Policy: "token_bucket", Coordination: "local", Limit: 5, Capacity: 5, Rate: 0, Arrivals: 12}
	a, err := Simulate(s)
	if err != nil {
		t.Fatal(err)
	}
	b, err := Simulate(s)
	if err != nil {
		t.Fatal(err)
	}
	ja, _ := json.Marshal(a)
	jb, _ := json.Marshal(b)
	if string(ja) != string(jb) {
		t.Fatal("seeded replay differs")
	}
	s.Replicas = 3
	c, err := Simulate(s)
	if err != nil {
		t.Fatal(err)
	}
	if c.Metrics.Admitted < a.Metrics.Admitted || c.Metrics.BurstOvershoot <= a.Metrics.BurstOvershoot {
		t.Fatalf("partition should expose overshoot: single=%+v partition=%+v", a.Metrics, c.Metrics)
	}
}
func TestFaultLossAndSlidingWindowBoundary(t *testing.T) {
	s := Scenario{Duration: 20, Replicas: 2, Clients: 4, Policy: "sliding_window", Coordination: "periodic", Limit: 4, Window: 10, SyncInterval: 2, Requests: []Request{{0, "a", 0}, {0, "b", 0}, {0, "c", 1}, {1, "d", 1}}, Faults: []Fault{{From: 0, To: 10, Drop: true, Delay: 3, Reorder: 1}}}
	r, err := Simulate(s)
	if err != nil {
		t.Fatal(err)
	}
	if r.Metrics.Admitted != 4 || r.Metrics.LostMessages == 0 || r.Metrics.ConvergenceTicks == 0 {
		t.Fatalf("unexpected fault/boundary result: %+v", r.Metrics)
	}
	if !reflect.DeepEqual(r.Outcomes[0].At, r.Outcomes[1].At) {
		t.Fatal("unexpected ordering")
	}
}
