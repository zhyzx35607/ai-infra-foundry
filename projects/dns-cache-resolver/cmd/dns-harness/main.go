package main

import (
	"context"
	"fmt"
	"sync"
	"sync/atomic"
	"time"

	resolver "dns-cache-resolver"
)

func main() {
	var upstreamCalls atomic.Uint64
	upstream := resolver.UpstreamFunc(func(_ context.Context, q resolver.Query) (resolver.Response, error) {
		upstreamCalls.Add(1)
		time.Sleep(40 * time.Millisecond)
		if q.Name == "absent.example." {
			return resolver.Response{NXDomain: true, Authority: []resolver.Record{{Type: 6, TTL: 3, SOA: &resolver.SOA{Minimum: 2}}}}, nil
		}
		return resolver.Response{Answers: []resolver.Record{{Name: q.Name, Type: q.Type, Class: q.Class, TTL: 3, Data: "192.0.2.10"}}}, nil
	})
	r := resolver.New(resolver.Config{CacheCapacity: 1, MaxRetries: 1}, upstream)
	q := resolver.Query{Name: "cache.example", Type: 1, Class: 1}
	var wg sync.WaitGroup
	for i := 0; i < 8; i++ {
		wg.Add(1)
		go func() { defer wg.Done(); _, _ = r.Resolve(context.Background(), q) }()
	}
	wg.Wait()
	_, _ = r.Resolve(context.Background(), q)
	negative := resolver.Query{Name: "absent.example", Type: 1, Class: 1}
	_, _ = r.Resolve(context.Background(), negative)
	_, _ = r.Resolve(context.Background(), negative)
	_, _ = r.Resolve(context.Background(), q)
	time.Sleep(3100 * time.Millisecond)
	_, _ = r.Resolve(context.Background(), q)
	cache, stats := r.CacheStats(), r.Stats()
	fmt.Printf("hits=%d misses=%d coalesced=%d expirations=%d evictions=%d entries=%d upstream_calls=%d attempts=%d failures=%d upstream_latency_ms=%.3f\n", cache.Hits, cache.Misses, stats.Coalesced, cache.Expirations, cache.Evictions, cache.Entries, upstreamCalls.Load(), stats.UpstreamAttempts, stats.UpstreamFailures, float64(stats.UpstreamLatency)/float64(time.Millisecond))
}
