package resolver

import (
	"context"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestCacheTTLNegativeAndCapacity(t *testing.T) {
	var calls atomic.Int64
	upstream := UpstreamFunc(func(_ context.Context, q Query) (Response, error) {
		calls.Add(1)
		if q.Name == "missing.example." {
			return Response{NXDomain: true, Authority: []Record{{Type: 6, TTL: 2, SOA: &SOA{Minimum: 1}}}}, nil
		}
		return Response{Answers: []Record{{Name: q.Name, Type: q.Type, Class: q.Class, TTL: 1, Data: "192.0.2.1"}}}, nil
	})
	r := New(Config{CacheCapacity: 1}, upstream)
	query := Query{Name: "Example.COM", Type: 1, Class: 1}
	if _, err := r.Resolve(context.Background(), query); err != nil {
		t.Fatal(err)
	}
	if _, err := r.Resolve(context.Background(), Query{Name: "example.com.", Type: 1, Class: 1}); err != nil {
		t.Fatal(err)
	}
	if calls.Load() != 1 {
		t.Fatalf("canonical cache miss made %d upstream calls", calls.Load())
	}
	time.Sleep(1100 * time.Millisecond)
	if _, err := r.Resolve(context.Background(), query); err != nil {
		t.Fatal(err)
	}
	if r.CacheStats().Expirations != 1 {
		t.Fatalf("expected expiry, stats=%+v", r.CacheStats())
	}
	negative := Query{Name: "missing.example", Type: 1, Class: 1}
	if _, err := r.Resolve(context.Background(), negative); err != nil {
		t.Fatal(err)
	}
	if _, err := r.Resolve(context.Background(), negative); err != nil {
		t.Fatal(err)
	}
	if calls.Load() != 3 {
		t.Fatalf("negative cache failed, upstream calls=%d", calls.Load())
	}
	if r.CacheStats().Entries != 1 || r.CacheStats().Evictions == 0 {
		t.Fatalf("capacity not enforced: %+v", r.CacheStats())
	}
}

func TestConcurrentCoalescing(t *testing.T) {
	var calls atomic.Int64
	started := make(chan struct{})
	upstream := UpstreamFunc(func(_ context.Context, q Query) (Response, error) {
		calls.Add(1)
		close(started)
		time.Sleep(30 * time.Millisecond)
		return Response{Answers: []Record{{Name: q.Name, Type: q.Type, Class: q.Class, TTL: 30}}}, nil
	})
	r := New(Config{CacheCapacity: 8}, upstream)
	query := Query{Name: "shared.example", Type: 1, Class: 1}
	const clients = 16
	var wg sync.WaitGroup
	wg.Add(clients)
	for i := 0; i < clients; i++ {
		go func() {
			defer wg.Done()
			if _, err := r.Resolve(context.Background(), query); err != nil {
				t.Error(err)
			}
		}()
	}
	<-started
	wg.Wait()
	if calls.Load() != 1 || r.Stats().Coalesced == 0 {
		t.Fatalf("coalescing failed: calls=%d stats=%+v", calls.Load(), r.Stats())
	}
}

func TestRetriesAreBounded(t *testing.T) {
	var calls atomic.Int64
	upstream := UpstreamFunc(func(context.Context, Query) (Response, error) {
		calls.Add(1)
		return Response{}, context.DeadlineExceeded
	})
	r := New(Config{MaxRetries: 2}, upstream)
	_, err := r.Resolve(context.Background(), Query{Name: "x.example", Type: 1, Class: 1})
	if err != context.DeadlineExceeded || calls.Load() != 3 {
		t.Fatalf("err=%v calls=%d", err, calls.Load())
	}
}
