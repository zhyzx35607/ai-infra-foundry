package cache

import (
	"container/list"
	"context"
	"errors"
	"hash/maphash"
	"sync"
	"sync/atomic"
	"time"
)

var ErrInvalidConfig = errors.New("cache: capacity and shard count must be positive")

// Clock supplies the current time. Implementations must be safe for concurrent use.
type Clock interface{ Now() time.Time }
type realClock struct{}

func (realClock) Now() time.Time { return time.Now() }

// Config controls cache bounds and expiration. TTL <= 0 disables expiration.
type Config struct {
	Capacity int
	Shards   int
	TTL      time.Duration
	Clock    Clock
}

type entry[V any] struct {
	key     string
	value   V
	expires time.Time
	element *list.Element
}
type shard[V any] struct {
	mu       sync.Mutex
	items    map[string]*entry[V]
	lru      list.List
	capacity int
}
type flight[V any] struct {
	done  chan struct{}
	value V
	err   error
}

// Stats is a point-in-time aggregate of cache and loader activity.
type Stats struct {
	Hits, Misses, Expirations, Evictions, Loads, Coalesced, LoadErrors uint64
	Entries                                                            int
}
type counters struct{ hits, misses, expirations, evictions, loads, coalesced, loadErrors atomic.Uint64 }

// Cache is a bounded, sharded TTL cache. Values are copied by assignment; callers
// storing pointers remain responsible for synchronizing mutations to the pointed-to data.
type Cache[V any] struct {
	shards   []shard[V]
	capacity int
	ttl      time.Duration
	clock    Clock
	seed     maphash.Seed
	flightMu sync.Mutex
	flights  map[string]*flight[V]
	stats    counters
}

func New[V any](cfg Config) (*Cache[V], error) {
	if cfg.Capacity <= 0 || cfg.Shards <= 0 {
		return nil, ErrInvalidConfig
	}
	if cfg.Clock == nil {
		cfg.Clock = realClock{}
	}
	c := &Cache[V]{capacity: cfg.Capacity, ttl: cfg.TTL, clock: cfg.Clock, seed: maphash.MakeSeed(), flights: make(map[string]*flight[V]), shards: make([]shard[V], cfg.Shards)}
	base, rem := cfg.Capacity/cfg.Shards, cfg.Capacity%cfg.Shards
	for i := range c.shards {
		cap := base
		if i < rem {
			cap++
		}
		c.shards[i] = shard[V]{items: make(map[string]*entry[V]), capacity: cap}
	}
	return c, nil
}

func (c *Cache[V]) index(key string) int {
	return int(maphash.String(c.seed, key) % uint64(len(c.shards)))
}
func (c *Cache[V]) deadline() time.Time {
	if c.ttl <= 0 {
		return time.Time{}
	}
	return c.clock.Now().Add(c.ttl)
}

// Get returns a live value and records hit, miss, and lazy expiration statistics.
func (c *Cache[V]) Get(key string) (V, bool) {
	s := &c.shards[c.index(key)]
	s.mu.Lock()
	defer s.mu.Unlock()
	if e := s.items[key]; e != nil {
		if !e.expires.IsZero() && !c.clock.Now().Before(e.expires) {
			c.remove(s, e)
			c.stats.expirations.Add(1)
			c.stats.misses.Add(1)
			var zero V
			return zero, false
		}
		s.lru.MoveToFront(e.element)
		c.stats.hits.Add(1)
		return e.value, true
	}
	c.stats.misses.Add(1)
	var zero V
	return zero, false
}

// Set inserts or replaces a value, evicting the least recently used entry in its shard.
func (c *Cache[V]) Set(key string, value V) {
	s := &c.shards[c.index(key)]
	s.mu.Lock()
	defer s.mu.Unlock()
	if e := s.items[key]; e != nil {
		e.value = value
		e.expires = c.deadline()
		s.lru.MoveToFront(e.element)
		return
	}
	if s.capacity == 0 {
		return
	}
	e := &entry[V]{key: key, value: value, expires: c.deadline()}
	e.element = s.lru.PushFront(e)
	s.items[key] = e
	if len(s.items) > s.capacity {
		victim := s.lru.Back().Value.(*entry[V])
		c.remove(s, victim)
		c.stats.evictions.Add(1)
	}
}

// Delete removes key and reports whether it was present.
func (c *Cache[V]) Delete(key string) bool {
	s := &c.shards[c.index(key)]
	s.mu.Lock()
	defer s.mu.Unlock()
	e := s.items[key]
	if e == nil {
		return false
	}
	c.remove(s, e)
	return true
}

func (c *Cache[V]) remove(s *shard[V], e *entry[V]) { delete(s.items, e.key); s.lru.Remove(e.element) }

// Prune removes expired entries across all shards and returns the number removed.
func (c *Cache[V]) Prune() int {
	now := c.clock.Now()
	removed := 0
	for i := range c.shards {
		s := &c.shards[i]
		s.mu.Lock()
		for _, e := range s.items {
			if !e.expires.IsZero() && !now.Before(e.expires) {
				c.remove(s, e)
				removed++
				c.stats.expirations.Add(1)
			}
		}
		s.mu.Unlock()
	}
	return removed
}

// Len returns the current aggregate entry count, including entries not yet lazily expired.
func (c *Cache[V]) Len() int {
	n := 0
	for i := range c.shards {
		s := &c.shards[i]
		s.mu.Lock()
		n += len(s.items)
		s.mu.Unlock()
	}
	return n
}

// Stats returns cumulative operation counters and a consistent bounded entry count.
func (c *Cache[V]) Stats() Stats {
	return Stats{Hits: c.stats.hits.Load(), Misses: c.stats.misses.Load(), Expirations: c.stats.expirations.Load(), Evictions: c.stats.evictions.Load(), Loads: c.stats.loads.Load(), Coalesced: c.stats.coalesced.Load(), LoadErrors: c.stats.loadErrors.Load(), Entries: c.Len()}
}

// GetOrLoad returns a cached value or coordinates one loader call per key. A
// canceled waiter leaves independently; the leader's context controls the loader.
func (c *Cache[V]) GetOrLoad(ctx context.Context, key string, loader func(context.Context) (V, error)) (V, error) {
	if v, ok := c.Get(key); ok {
		return v, nil
	}
	c.flightMu.Lock()
	if f := c.flights[key]; f != nil {
		c.stats.coalesced.Add(1)
		c.flightMu.Unlock()
		select {
		case <-ctx.Done():
			var zero V
			return zero, ctx.Err()
		case <-f.done:
			return f.value, f.err
		}
	}
	f := &flight[V]{done: make(chan struct{})}
	c.flights[key] = f
	c.flightMu.Unlock()
	c.stats.loads.Add(1)
	f.value, f.err = loader(ctx)
	if f.err == nil {
		c.Set(key, f.value)
	} else {
		c.stats.loadErrors.Add(1)
	}
	c.flightMu.Lock()
	delete(c.flights, key)
	close(f.done)
	c.flightMu.Unlock()
	return f.value, f.err
}
