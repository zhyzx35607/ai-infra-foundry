package swarm

import (
	"testing"
	"time"
)

func TestIncarnationRefutationAndBoundedGossip(t *testing.T) {
	tab, err := NewTable("a", "127.0.0.1:0", Config{GossipQueue: 2})
	if err != nil {
		t.Fatal(err)
	}
	if !tab.Apply(Member{ID: "b", Address: "127.0.0.1:1", Incarnation: 4, State: Alive}) {
		t.Fatal("new member not accepted")
	}
	if !tab.Apply(Member{ID: "b", Address: "127.0.0.1:1", Incarnation: 4, State: Suspect}) {
		t.Fatal("suspicion not accepted")
	}
	if tab.Apply(Member{ID: "b", Address: "127.0.0.1:1", Incarnation: 4, State: Alive}) {
		t.Fatal("equal-incarnation alive update must not clear suspicion")
	}
	if !tab.Apply(Member{ID: "a", Address: "127.0.0.1:0", Incarnation: 1, State: Suspect}) {
		t.Fatal("self suspicion must be refuted")
	}
	if got := tab.Self(); got.State != Alive || got.Incarnation != 2 {
		t.Fatalf("self refutation = %+v", got)
	}
	if tab.QueueLen() > 2 {
		t.Fatalf("gossip queue exceeded bound: %d", tab.QueueLen())
	}
	if len(tab.DrainGossip(1)) != 1 {
		t.Fatal("bounded drain returned wrong count")
	}
}

func TestUDPJoinAndProbe(t *testing.T) {
	cfg := Config{ProbeInterval: 10 * time.Millisecond, ProbeTimeout: 50 * time.Millisecond, SuspicionTimeout: 100 * time.Millisecond}
	a, err := Listen("a", "127.0.0.1:0", cfg)
	if err != nil {
		t.Fatal(err)
	}
	defer a.Close()
	b, err := Listen("b", "127.0.0.1:0", cfg)
	if err != nil {
		t.Fatal(err)
	}
	defer b.Close()
	if err := a.Join(b.Table.Self()); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(time.Second)
	for time.Now().Before(deadline) {
		if len(b.Table.Snapshot()) >= 2 && a.Table.Stats().DirectProbes > 0 && a.Table.Stats().Acks > 0 {
			return
		}
		time.Sleep(5 * time.Millisecond)
	}
	t.Fatalf("join/probe did not complete: a=%+v b=%+v stats=%+v", a.Table.Snapshot(), b.Table.Snapshot(), a.Table.Stats())
}
