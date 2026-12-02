package main

import (
	"context"
	"fmt"
	"sync"
	"sync/atomic"
	"time"

	cache "github.com/zhyzx35607/ai-infra-foundry/projects/sharded-ttl-cache"
)

func main() {
	c, _ := cache.New[int](cache.Config{Capacity: 1024, Shards: 16, TTL: 20 * time.Millisecond})
	c.Set("hit", 1)
	c.Get("hit")
	c.Get("missing")
	time.Sleep(25 * time.Millisecond)
	c.Get("hit")
	var calls atomic.Int64
	const waiters = 64
	start := make(chan struct{})
	var wg sync.WaitGroup
	for i := 0; i < waiters; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			<-start
			_, _ = c.GetOrLoad(context.Background(), "burst", func(context.Context) (int, error) { calls.Add(1); time.Sleep(10 * time.Millisecond); return 99, nil })
		}()
	}
	close(start)
	wg.Wait()
	s := c.Stats()
	fmt.Printf("hits=%d misses=%d expirations=%d evictions=%d loads=%d coalesced=%d load_errors=%d entries=%d waiters=%d loader_calls=%d\n", s.Hits, s.Misses, s.Expirations, s.Evictions, s.Loads, s.Coalesced, s.LoadErrors, s.Entries, waiters, calls.Load())
}
