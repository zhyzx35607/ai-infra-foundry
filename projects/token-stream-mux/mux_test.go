package mux

import (
	"bytes"
	"context"
	"errors"
	"io"
	"strings"
	"sync"
	"testing"
	"time"
)

func TestFragmentedSSE(t *testing.T) {
	p := NewParser(128)
	var got []Event
	for _, part := range []string{": comment\r\nid: 7\r\nevent: token\r\ndata: hel", "lo\r\ndata: world\r\n\r\nevent: done\ndata: [DONE]\n\n"} {
		ev, err := p.Feed([]byte(part))
		if err != nil {
			t.Fatal(err)
		}
		got = append(got, ev...)
	}
	if len(got) != 2 || got[0].Data != "hello\nworld" || got[0].ID != "7" || got[1].Event != "done" {
		t.Fatalf("unexpected events: %#v", got)
	}
}

type slowWriter struct {
	gate    <-chan struct{}
	started chan struct{}
	buf     bytes.Buffer
}

func (w *slowWriter) Write(p []byte) (int, error) {
	select {
	case w.started <- struct{}{}:
	default:
	}
	<-w.gate
	return w.buf.Write(p)
}
func TestSlowConsumerBoundAndCancel(t *testing.T) {
	c := &Counters{}
	s := NewStream(context.Background(), Config{QueueBytes: 4, Policy: Block}, c)
	gate := make(chan struct{})
	w := &slowWriter{gate: gate, started: make(chan struct{}, 1)}
	relayDone := make(chan error, 1)
	go func() { relayDone <- s.Relay(context.Background(), w) }()
	blocked := make(chan error, 1)
	if err := s.Publish(context.Background(), []byte("aa")); err != nil {
		t.Fatal(err)
	}
	<-w.started
	deadline := time.Now().Add(time.Second)
	for c.Snapshot().QueuedBytes != 2 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	go func() { blocked <- s.Publish(context.Background(), []byte("bb")) }()
	deadline = time.Now().Add(time.Second)
	for c.Snapshot().QueuedBytes != 4 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if q := c.Snapshot().QueuedBytes; q > 4 || q != 4 {
		t.Fatalf("queue bound violated: %d", q)
	}
	select {
	case err := <-blocked:
		t.Fatalf("publish should block: %v", err)
	case <-time.After(20 * time.Millisecond):
	}
	close(gate)
	if err := <-blocked; err != nil {
		t.Fatal(err)
	}
	// Let relay consume both events, then explicit cancellation propagates to the stream.
	deadline = time.Now().Add(time.Second)
	for c.Snapshot().QueuedBytes != 0 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	s.Cancel()
	select {
	case <-relayDone:
	case <-time.After(time.Second):
		t.Fatal("relay did not stop")
	}
	if c.Snapshot().Cancellations == 0 {
		t.Fatalf("counters: %+v", c.Snapshot())
	}
}
func TestBoundedOverflowPolicy(t *testing.T) {
	s := NewStream(context.Background(), Config{QueueBytes: 2, Policy: CancelSlowClient}, nil)
	if err := s.Publish(context.Background(), []byte("abc")); !errors.Is(err, ErrSlowConsumer) {
		t.Fatalf("got %v", err)
	}
	select {
	case <-s.Context().Done():
	default:
		t.Fatal("overflow did not cancel")
	}
}
func TestRunUpstreamFragmented(t *testing.T) {
	c := &Counters{}
	s := NewStream(context.Background(), Config{QueueBytes: 64, Policy: Block}, c)
	r := &collect{}
	src := make(chan []byte, 2)
	src <- []byte("data: one\n\ndata: two\n\n")
	close(src)
	relayDone := make(chan error, 1)
	go func() { relayDone <- s.Relay(context.Background(), r) }()
	err := RunUpstream(context.Background(), NewParser(64), s, src)
	if err != nil {
		t.Fatal(err)
	}
	if c.Snapshot().CompletedStreams != 1 {
		t.Fatalf("counters: %+v", c.Snapshot())
	}
	deadline := time.Now().Add(time.Second)
	for r.String() != "onetwo" && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if got := r.String(); got != "onetwo" {
		t.Fatalf("got %q", got)
	}
	<-relayDone
}

type collect struct {
	mu sync.Mutex
	strings.Builder
}

func (c *collect) Write(p []byte) (int, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.Builder.Write(p)
}
func (c *collect) String() string { c.mu.Lock(); defer c.mu.Unlock(); return c.Builder.String() }

var _ io.Writer = (*collect)(nil)
