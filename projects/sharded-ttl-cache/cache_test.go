package cache

import (
	"context"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

type fakeClock struct {
	mu  sync.Mutex
	now time.Time
}

func (f *fakeClock) Now() time.Time          { f.mu.Lock(); defer f.mu.Unlock(); return f.now }
func (f *fakeClock) Advance(d time.Duration) { f.mu.Lock(); f.now = f.now.Add(d); f.mu.Unlock() }

func TestTTLPruneAndBoundedEviction(t *testing.T) {
	clock := &fakeClock{now: time.Unix(10, 0)}
	c, err := New[int](Config{Capacity: 2, Shards: 1, TTL: time.Second, Clock: clock})
	if err != nil {
		t.Fatal(err)
	}
	c.Set("a", 1)
	c.Set("b", 2)
	c.Get("a")
	c.Set("c", 3)
	if c.Len() != 2 {
		t.Fatalf("len=%d", c.Len())
	}
	if _, ok := c.Get("b"); ok {
		t.Fatal("least recently used key survived")
	}
	clock.Advance(time.Second)
	if n := c.Prune(); n != 2 {
		t.Fatalf("pruned=%d", n)
	}
	s := c.Stats()
	if s.Entries != 0 || s.Evictions != 1 || s.Expirations != 2 {
		t.Fatalf("stats=%+v", s)
	}
}

func TestGetOrLoadCoalescesConcurrentCallers(t *testing.T) {
	c, _ := New[int](Config{Capacity: 8, Shards: 4})
	const callers = 64
	start := make(chan struct{})
	release := make(chan struct{})
	var calls atomic.Int32
	var wg sync.WaitGroup
	values := make([]int, callers)
	errs := make([]error, callers)
	for i := range values {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			<-start
			values[i], errs[i] = c.GetOrLoad(context.Background(), "shared", func(context.Context) (int, error) { calls.Add(1); <-release; return 42, nil })
		}(i)
	}
	close(start)
	time.Sleep(25 * time.Millisecond)
	close(release)
	wg.Wait()
	if calls.Load() != 1 {
		t.Fatalf("loader calls=%d", calls.Load())
	}
	for i, v := range values {
		if errs[i] != nil || v != 42 {
			t.Fatalf("caller %d got %d, %v", i, v, errs[i])
		}
	}
	if s := c.Stats(); s.Loads != 1 || s.Coalesced == 0 {
		t.Fatalf("stats=%+v", s)
	}
}

func TestCanceledWaiterDoesNotCancelLeader(t *testing.T) {
	c, _ := New[int](Config{Capacity: 2, Shards: 1})
	begun := make(chan struct{})
	release := make(chan struct{})
	leaderDone := make(chan int, 1)
	go func() {
		v, _ := c.GetOrLoad(context.Background(), "k", func(context.Context) (int, error) { close(begun); <-release; return 7, nil })
		leaderDone <- v
	}()
	<-begun
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := c.GetOrLoad(ctx, "k", func(context.Context) (int, error) { return 0, nil }); err != context.Canceled {
		t.Fatalf("err=%v", err)
	}
	close(release)
	if v := <-leaderDone; v != 7 {
		t.Fatalf("leader value=%d", v)
	}
}
