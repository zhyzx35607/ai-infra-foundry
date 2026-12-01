package gateway

import (
	"context"
	"errors"
	"testing"
	"time"
)

type blockingUpstream struct{ started chan struct{} }

func (u blockingUpstream) Call(ctx context.Context, req Request) (any, error) {
	close(u.started)
	<-ctx.Done()
	return nil, ctx.Err()
}

func TestBufferAcknowledgementAndResumeGap(t *testing.T) {
	s := NewSessionManager(Limits{EventBuffer: 2}).Create()
	for _, kind := range []string{"one", "two"} {
		if _, err := s.Publish(kind, nil); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := s.Publish("three", nil); !errors.Is(err, ErrBackpressure) {
		t.Fatalf("expected backpressure, got %v", err)
	}
	if err := s.Acknowledge(1); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Publish("three", nil); err != nil {
		t.Fatal(err)
	}
	r, err := s.Resume(0)
	if err != nil {
		t.Fatal(err)
	}
	if !r.Gap || r.OldestCursor != 2 || len(r.Events) != 2 {
		t.Fatalf("unexpected replay: %+v", r)
	}
	if _, err = s.Resume(4); !errors.Is(err, ErrResumeCursor) {
		t.Fatalf("expected invalid cursor, got %v", err)
	}
}

func TestCallCancellationAndIdleExpiry(t *testing.T) {
	m := NewSessionManager(Limits{MaxInFlight: 1, IdleTimeout: time.Millisecond})
	s := m.Create()
	started := make(chan struct{})
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { _, err := s.Call(ctx, blockingUpstream{started}, "tool", nil); done <- err }()
	<-started
	_, err := s.Call(context.Background(), blockingUpstream{make(chan struct{})}, "other", nil)
	if !errors.Is(err, ErrRequestLimit) {
		t.Fatalf("expected request limit, got %v", err)
	}
	cancel()
	if err = <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("expected propagated cancellation, got %v", err)
	}
	if n := m.ExpireIdle(time.Now().Add(time.Second)); n != 1 {
		t.Fatalf("expired %d sessions", n)
	}
	if _, err = m.Get(s.ID); !errors.Is(err, ErrSessionNotFound) {
		t.Fatalf("expected removed session, got %v", err)
	}
}
