package resolver

import (
	"container/list"
	"sync"
	"time"
)

type cacheEntry struct {
	key      Query
	response Response
	expires  time.Time
	inserted time.Time
}

// CacheStats reports cumulative cache operations and current occupancy.
type CacheStats struct {
	Hits, Misses, Expirations, Evictions uint64
	Entries                              int
}

// Cache is a bounded concurrent LRU cache. Capacity zero disables storage.
type Cache struct {
	mu                                   sync.Mutex
	capacity                             int
	entries                              map[Query]*list.Element
	lru                                  *list.List
	hits, misses, expirations, evictions uint64
}

func NewCache(capacity int) *Cache {
	if capacity < 0 {
		capacity = 0
	}
	return &Cache{capacity: capacity, entries: make(map[Query]*list.Element), lru: list.New()}
}

func (c *Cache) get(key Query, now time.Time) (Response, bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	element, ok := c.entries[key]
	if !ok {
		c.misses++
		return Response{}, false
	}
	entry := element.Value.(*cacheEntry)
	if !now.Before(entry.expires) {
		c.remove(element)
		c.expirations++
		c.misses++
		return Response{}, false
	}
	c.hits++
	c.lru.MoveToFront(element)
	return remainingResponse(entry.response, now.Sub(entry.inserted)), true
}

func (c *Cache) put(key Query, response Response, ttl time.Duration, now time.Time) {
	if c.capacity == 0 || ttl <= 0 {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if old, ok := c.entries[key]; ok {
		c.remove(old)
	}
	element := c.lru.PushFront(&cacheEntry{key: key, response: cloneResponse(response), expires: now.Add(ttl), inserted: now})
	c.entries[key] = element
	if len(c.entries) > c.capacity {
		c.remove(c.lru.Back())
		c.evictions++
	}
}

func (c *Cache) remove(element *list.Element) {
	entry := element.Value.(*cacheEntry)
	delete(c.entries, entry.key)
	c.lru.Remove(element)
}

func (c *Cache) Stats() CacheStats {
	c.mu.Lock()
	defer c.mu.Unlock()
	return CacheStats{Hits: c.hits, Misses: c.misses, Expirations: c.expirations, Evictions: c.evictions, Entries: len(c.entries)}
}
