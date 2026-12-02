package gcra

import (
	"sort"
	"sync"
	"time"
)

// Store provides per-key GCRA state. Callers pass time explicitly so expiration
// and replay behavior remain deterministic under an injected clock.
type Store interface {
	Get(key string, now time.Time) (State, bool)
	Set(key string, state State, now time.Time)
	Stats() StoreStats
}

// StoreStats describes bounded-store pressure and lifetime removals.
type StoreStats struct {
	Entries     int    `json:"entries"`
	Capacity    int    `json:"capacity"`
	Expirations uint64 `json:"expirations"`
	Evictions   uint64 `json:"evictions"`
}

type storeEntry struct {
	state     State
	expiresAt time.Time
	access    uint64
}

// MemoryStore is a concurrency-safe, bounded LRU store. Expiration is
// evaluated against the time supplied to Get or Set, never wall-clock time.
type MemoryStore struct {
	mu       sync.Mutex
	capacity int
	ttl      time.Duration
	entries  map[string]storeEntry
	sequence uint64
	expired  uint64
	evicted  uint64
}

// NewMemoryStore constructs a store with a positive maximum key count.
func NewMemoryStore(capacity int, ttl time.Duration) *MemoryStore {
	if capacity <= 0 || ttl <= 0 {
		panic("gcra: store capacity and TTL must be positive")
	}
	return &MemoryStore{capacity: capacity, ttl: ttl, entries: make(map[string]storeEntry, capacity)}
}

func (s *MemoryStore) Get(key string, now time.Time) (State, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	// Reap all expired entries on every operation so stale keys do not consume
	// capacity or make Stats report entries that are already expired at `now`.
	s.expire(now)
	e, ok := s.entries[key]
	if !ok {
		return State{}, false
	}
	e.access = s.nextSequence()
	s.entries[key] = e
	return e.state, true
}

func (s *MemoryStore) Set(key string, state State, now time.Time) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.expire(now)
	expiresAt := now.Add(s.ttl)
	if e, ok := s.entries[key]; ok {
		e.state = state
		e.expiresAt = expiresAt
		e.access = s.nextSequence()
		s.entries[key] = e
		return
	}
	if len(s.entries) >= s.capacity {
		s.evictLRU()
	}
	s.entries[key] = storeEntry{state: state, expiresAt: expiresAt, access: s.nextSequence()}
}

func (s *MemoryStore) Stats() StoreStats {
	s.mu.Lock()
	defer s.mu.Unlock()
	return StoreStats{Entries: len(s.entries), Capacity: s.capacity, Expirations: s.expired, Evictions: s.evicted}
}

func (s *MemoryStore) expire(now time.Time) {
	for key, e := range s.entries {
		if !e.expiresAt.After(now) {
			delete(s.entries, key)
			s.expired++
		}
	}
}

func (s *MemoryStore) evictLRU() {
	keys := make([]string, 0, len(s.entries))
	for key := range s.entries {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	victim := keys[0]
	for _, key := range keys[1:] {
		if s.entries[key].access < s.entries[victim].access {
			victim = key
		}
	}
	delete(s.entries, victim)
	s.evicted++
}

func (s *MemoryStore) nextSequence() uint64 {
	s.sequence++
	if s.sequence == 0 {
		// Wrap is practically unreachable, but preserve deterministic recency if
		// the counter ever wraps by compacting current entries in stable order.
		keys := make([]string, 0, len(s.entries))
		for key := range s.entries {
			keys = append(keys, key)
		}
		sort.Slice(keys, func(i, j int) bool {
			a, b := s.entries[keys[i]], s.entries[keys[j]]
			if a.access == b.access {
				return keys[i] < keys[j]
			}
			return a.access < b.access
		})
		for i, key := range keys {
			e := s.entries[key]
			e.access = uint64(i + 1)
			s.entries[key] = e
		}
		s.sequence = uint64(len(keys)) + 1
	}
	return s.sequence
}
