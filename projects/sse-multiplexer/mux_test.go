package mux

import (
	"bytes"
	"context"
	"errors"
	"testing"
)

func TestParserIncrementalAndEncoder(t *testing.T) {
	p := NewParser(128)
	var events []Event
	for _, chunk := range []string{": ping\r\nid: up\r\nevent: token\r\ndata: hello\r\ndata: wor", "ld\r\n\r\n"} {
		got, err := p.Feed([]byte(chunk))
		if err != nil {
			t.Fatal(err)
		}
		events = append(events, got...)
	}
	if len(events) != 1 || events[0].Data != "hello\nworld" || events[0].ID != "up" || events[0].Event != "token" {
		t.Fatalf("events: %#v", events)
	}
	var wire bytes.Buffer
	if err := Encode(&wire, Event{ID: "2", Source: "worker-a", Data: "a\nb"}); err != nil {
		t.Fatal(err)
	}
	if !bytes.Contains(wire.Bytes(), []byte("source: worker-a\ndata: a\ndata: b")) {
		t.Fatalf("encoded %q", wire.String())
	}
	parsed := NewParser(128)
	decoded, err := parsed.Feed(wire.Bytes())
	if err != nil || len(decoded) != 1 || decoded[0].Source != "worker-a" || decoded[0].Data != "a\nb" {
		t.Fatalf("decoded events %#v, error %v", decoded, err)
	}
}

func TestFanInBoundReplayAndGap(t *testing.T) {
	c := &Counters{}
	m := New(Config{ReplayEvents: 2}, c)
	ctx := context.Background()
	sub, _, err := m.Subscribe(ctx, 150, DropNewest, "")
	if err != nil {
		t.Fatal(err)
	}
	defer m.Unsubscribe(sub)
	for i := 0; i < 4; i++ {
		if err := m.Publish(ctx, "upstream", Event{Data: "x"}); err != nil {
			t.Fatal(err)
		}
	}
	if got := c.Snapshot(); got.QueuedBytes > 150 || got.Dropped != 2 {
		t.Fatalf("counters: %+v", got)
	}
	replay, err := m.Resume("0")
	if err != nil {
		t.Fatal(err)
	}
	if !replay.Gap || len(replay.Events) != 2 || replay.Events[0].ID != "3" || replay.Events[1].Source != "upstream" {
		t.Fatalf("replay: %+v", replay)
	}
	if _, err = m.Resume("bogus"); err == nil {
		t.Fatal("invalid resume ID accepted")
	}
}

func TestOversizedFrameAndCancelSlow(t *testing.T) {
	p := NewParser(8)
	if _, err := p.Feed([]byte("data: 1234\n\n")); !errors.Is(err, ErrFrameTooLarge) {
		t.Fatalf("got %v", err)
	}
	m := New(Config{}, nil)
	s, _, _ := m.Subscribe(context.Background(), 1, CancelSlowClient, "")
	err := s.Publish(context.Background(), Event{Data: "large"})
	if !errors.Is(err, ErrSlowConsumer) {
		t.Fatalf("got %v", err)
	}
	select {
	case <-s.Context().Done():
	default:
		t.Fatal("slow consumer was not cancelled")
	}
}
