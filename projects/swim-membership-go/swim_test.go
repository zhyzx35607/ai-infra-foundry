package swim

import (
	"math/rand"
	"reflect"
	"testing"
	"time"
)

func TestMembershipRejectsReorderedDuplicateAndStaleUpdates(t *testing.T) {
	m, err := NewMembership("node-a", 5*time.Second)
	if err != nil {
		t.Fatal(err)
	}

	if result := m.Apply(Update{NodeID: "node-b", Incarnation: 4, State: Alive}, 0); !result.Changed {
		t.Fatal("initial member was not accepted")
	}
	if result := m.Apply(Update{NodeID: "node-b", Incarnation: 4, State: Suspect}, time.Second); !result.Changed {
		t.Fatal("suspicion was not accepted")
	}
	if result := m.Apply(Update{NodeID: "node-b", Incarnation: 4, State: Suspect}, 2*time.Second); result.Changed {
		t.Fatal("duplicate suspicion changed membership")
	}
	if result := m.Apply(Update{NodeID: "node-b", Incarnation: 3, State: Dead}, 3*time.Second); result.Changed {
		t.Fatal("stale death update changed membership")
	}
	if result := m.Apply(Update{NodeID: "node-b", Incarnation: 5, State: Alive}, 4*time.Second); !result.Changed {
		t.Fatal("higher incarnation did not restore the member")
	}
	if result := m.Apply(Update{NodeID: "node-b", Incarnation: 4, State: Dead}, 5*time.Second); result.Changed {
		t.Fatal("reordered older death overwrote a newer alive update")
	}

	got, ok := m.Member("node-b")
	if !ok || got.State != Alive || got.Incarnation != 5 {
		t.Fatalf("unexpected final member state: %+v, present=%v", got, ok)
	}
}

func TestMembershipSelfRefutesSuspicionAndExpiresRemoteSuspicion(t *testing.T) {
	m, err := NewMembership("node-a", 3*time.Second)
	if err != nil {
		t.Fatal(err)
	}

	result := m.Apply(Update{NodeID: "node-a", Incarnation: 0, State: Suspect}, time.Second)
	if result.Refutation == nil || result.Refutation.State != Alive || result.Refutation.Incarnation != 1 {
		t.Fatalf("self suspicion was not refuted with a higher incarnation: %+v", result)
	}
	if result := m.Apply(Update{NodeID: "node-a", Incarnation: 0, State: Dead}, 2*time.Second); result.Refutation != nil {
		t.Fatal("stale self accusation caused another refutation")
	}

	if _, ok := m.Member("node-b"); ok {
		t.Fatal("unknown member unexpectedly exists")
	}
	m.Apply(Update{NodeID: "node-b", Incarnation: 2, State: Alive}, 0)
	if update, changed := m.MarkSuspect("node-b", time.Second); !changed || update.State != Suspect {
		t.Fatalf("could not mark remote member suspect: update=%+v changed=%v", update, changed)
	}
	if expired := m.Tick(3 * time.Second); len(expired) != 0 {
		t.Fatalf("suspicion expired early: %+v", expired)
	}
	expired := m.Tick(4 * time.Second)
	if len(expired) != 1 || expired[0].NodeID != "node-b" || expired[0].State != Dead {
		t.Fatalf("suspicion did not expire into a dead update: %+v", expired)
	}
}

func TestGossipQueueBoundsDeduplicatesAndRetransmitsFiniteRumors(t *testing.T) {
	q, err := NewGossipQueue(2)
	if err != nil {
		t.Fatal(err)
	}
	u := Update{NodeID: "node-b", Incarnation: 7, State: Suspect}
	if !q.Add(u) || q.Add(u) {
		t.Fatal("gossip queue did not suppress an exact duplicate")
	}
	q.Add(Update{NodeID: "node-c", Incarnation: 1, State: Alive})
	q.Add(Update{NodeID: "node-d", Incarnation: 1, State: Alive})
	if q.Len() > 2 {
		t.Fatalf("queue exceeded capacity: %d", q.Len())
	}

	var sent int
	for i := 0; i < 10; i++ {
		sent += len(q.Select(8, 2))
	}
	if sent == 0 || sent > 6 {
		t.Fatalf("unexpected finite retransmission count: %d", sent)
	}
	if q.Len() != 0 {
		t.Fatalf("exhausted rumors remained queued: %d", q.Len())
	}
}

func TestSchedulerUsesSeededTargetAndHelperSelection(t *testing.T) {
	members := []Member{
		{NodeID: "node-a", State: Alive},
		{NodeID: "node-b", State: Alive},
		{NodeID: "node-c", State: Alive},
		{NodeID: "node-d", State: Dead},
	}
	cfg := SchedulerConfig{
		Interval:        time.Second,
		ProbeTimeout:    250 * time.Millisecond,
		IndirectTimeout: 400 * time.Millisecond,
		IndirectFanout:  2,
	}
	makeScheduler := func() *Scheduler {
		s, err := NewScheduler("node-a", cfg, rand.New(rand.NewSource(73)))
		if err != nil {
			t.Fatal(err)
		}
		return s
	}
	schedulerA := makeScheduler()
	schedulerB := makeScheduler()
	first, ok := schedulerA.Next(time.Second, members)
	if !ok || first.Target == "node-a" || first.Target == "node-d" || first.Deadline <= first.StartedAt {
		t.Fatalf("invalid direct probe: %+v, ok=%v", first, ok)
	}
	second, _ := schedulerB.Next(time.Second, members)
	if first != second {
		t.Fatalf("same seed selected different targets: %+v vs %+v", first, second)
	}
	indirectA := schedulerA.Indirect(first, 2*time.Second, members)
	indirectB := schedulerB.Indirect(second, 2*time.Second, members)
	if !reflect.DeepEqual(indirectA, indirectB) {
		t.Fatalf("same seed selected different helpers: %+v vs %+v", indirectA, indirectB)
	}
	if indirectA.ProbeID != first.ID || indirectA.Target != first.Target || indirectA.Deadline <= 2*time.Second {
		t.Fatalf("invalid indirect probe: %+v", indirectA)
	}
	for _, helper := range indirectA.Helpers {
		if helper == "node-a" || helper == first.Target || helper == "node-d" {
			t.Fatalf("ineligible indirect helper selected: %q", helper)
		}
	}
}

func TestSimulationIsDeterministicAndDetectsFailure(t *testing.T) {
	cfg := Config{
		Nodes:            7,
		Seed:             73,
		Duration:         25 * time.Second,
		ProbeInterval:    time.Second,
		ProbeTimeout:     300 * time.Millisecond,
		IndirectTimeout:  300 * time.Millisecond,
		SuspicionTimeout: 3 * time.Second,
		IndirectFanout:   3,
		GossipFanout:     3,
		GossipCapacity:   128,
		FailNode:         "node-6",
		FailAt:           time.Second,
	}
	first, err := Run(cfg)
	if err != nil {
		t.Fatal(err)
	}
	second, err := Run(cfg)
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(first, second) {
		t.Fatal("same seed produced different simulation metrics")
	}
	if !first.Converged || first.DetectionLatency <= 0 || first.DetectionLatency > 10*time.Second {
		t.Fatalf("failed node was not detected within the expected bound: %+v", first)
	}
	if first.ConvergedAt < cfg.FailAt {
		t.Fatalf("cluster reported convergence before failure: %+v", first)
	}
	if first.Messages == 0 {
		t.Fatal("simulation reported no network messages")
	}
}

func TestHealthySimulationHasNoFalseSuspicions(t *testing.T) {
	result, err := Run(Config{
		Nodes:            5,
		Seed:             19,
		Duration:         15 * time.Second,
		ProbeInterval:    time.Second,
		ProbeTimeout:     300 * time.Millisecond,
		IndirectTimeout:  300 * time.Millisecond,
		SuspicionTimeout: 3 * time.Second,
		IndirectFanout:   2,
		GossipFanout:     2,
		GossipCapacity:   64,
	})
	if err != nil {
		t.Fatal(err)
	}
	if !result.Converged || result.FalseSuspicions != 0 {
		t.Fatalf("healthy cluster failed to converge cleanly: %+v", result)
	}
}
