package swim

import (
	"reflect"
	"testing"
	"time"
)

func TestSeededScenariosAreRepeatable(t *testing.T) {
	cases := map[string]Config{
		"healthy":        {Nodes: 5, Seed: 4, Duration: 20 * time.Second},
		"lossy":          {Nodes: 5, Seed: 8, Loss: .2, MaxDelay: 100 * time.Millisecond, Duration: 30 * time.Second},
		"partition-heal": {Nodes: 5, Seed: 9, Duration: 30 * time.Second, Partitions: []Partition{{Start: 3 * time.Second, End: 8 * time.Second, A: []string{"node-0", "node-1"}, B: []string{"node-2", "node-3", "node-4"}}}},
		"failed":         {Nodes: 5, Seed: 12, Duration: 30 * time.Second, Failures: map[string]time.Duration{"node-4": 2 * time.Second}},
	}
	for name, c := range cases {
		t.Run(name, func(t *testing.T) {
			a, e := Run(c)
			if e != nil {
				t.Fatal(e)
			}
			b, e := Run(c)
			if e != nil {
				t.Fatal(e)
			}
			if !reflect.DeepEqual(a, b) {
				t.Fatal("same seed produced different result")
			}
			if name != "lossy" && !a.Converged {
				t.Fatalf("expected convergence: %+v", a)
			}
			if name == "failed" {
				if _, ok := a.DetectionLatency["node-4"]; !ok {
					t.Fatal("failed member was not detected")
				}
			}
		})
	}
}
