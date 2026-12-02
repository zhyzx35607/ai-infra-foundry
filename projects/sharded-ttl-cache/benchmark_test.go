package cache

import (
	"context"
	"fmt"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func BenchmarkCache(b *testing.B) {
	for _, name := range []string{"hit", "miss", "expiration", "contention", "loader-coalescing"} {
		b.Run(name, func(b *testing.B) {
			c, _ := New[int](Config{Capacity: 4096, Shards: 32, TTL: time.Millisecond})
			c.Set("hit", 1)
			var calls atomic.Int64
			if name == "loader-coalescing" {
				_, _ = c.GetOrLoad(context.Background(), "load", func(context.Context) (int, error) { calls.Add(1); return 1, nil })
			}
			b.ReportAllocs()
			b.ResetTimer()
			for i := 0; i < b.N; i++ {
				switch name {
				case "hit":
					c.Get("hit")
				case "miss":
					c.Get(fmt.Sprintf("miss-%d", i))
				case "expiration":
					c.Set("expire", i)
					time.Sleep(2 * time.Millisecond)
					c.Get("expire")
				case "contention":
					var wg sync.WaitGroup
					for j := 0; j < 8; j++ {
						wg.Add(1)
						go func() { defer wg.Done(); c.Set("shared", 1); c.Get("shared") }()
					}
					wg.Wait()
				case "loader-coalescing":
					c.Delete("load")
					var wg sync.WaitGroup
					for j := 0; j < 8; j++ {
						wg.Add(1)
						go func() {
							defer wg.Done()
							_, _ = c.GetOrLoad(context.Background(), "load", func(context.Context) (int, error) { calls.Add(1); time.Sleep(time.Microsecond); return 1, nil })
						}()
					}
					wg.Wait()
				}
			}
			if name == "loader-coalescing" {
				b.ReportMetric(float64(calls.Load())/float64(b.N), "loader-calls/op")
			} else {
				b.ReportMetric(0, "loader-calls/op")
			}
		})
	}
}
