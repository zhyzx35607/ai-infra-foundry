package swim

import (
	"errors"
	"math"
	"sync"
)

type rumor struct {
	update        Update
	transmissions int
}

// GossipQueue retains the newest record per node until that record has been
// retransmitted enough times for the current cluster size.
type GossipQueue struct {
	mu       sync.Mutex
	capacity int
	entries  map[string]*rumor
	order    []string
}

// NewGossipQueue constructs a queue with a fixed upper bound on retained
// rumors.
func NewGossipQueue(capacity int) (*GossipQueue, error) {
	if capacity <= 0 {
		return nil, errors.New("gossip queue capacity must be positive")
	}
	return &GossipQueue{
		capacity: capacity,
		entries:  make(map[string]*rumor),
	}, nil
}

// Add queues a new record. Exact and older duplicates are suppressed while a
// record for that node remains queued. A newer incarnation or state replaces
// an older queued record. If the queue is full, its oldest rumor is evicted.
func (q *GossipQueue) Add(update Update) bool {
	q.mu.Lock()
	defer q.mu.Unlock()

	if !validUpdate(update) {
		return false
	}
	if queued, ok := q.entries[update.NodeID]; ok {
		if compareUpdates(update, queued.update) <= 0 {
			return false
		}
		queued.update = update
		queued.transmissions = 0
		return true
	}

	if len(q.entries) == q.capacity {
		q.evictOldest()
	}
	q.entries[update.NodeID] = &rumor{update: update}
	q.order = append(q.order, update.NodeID)
	return true
}

// Select returns up to limit rumors and records one transmission for each.
// A rumor is removed after ceil(log2(clusterSize))+1 transmissions, with one
// transmission for a single-node cluster.
func (q *GossipQueue) Select(limit, clusterSize int) []Update {
	q.mu.Lock()
	defer q.mu.Unlock()

	if limit <= 0 || len(q.order) == 0 {
		return nil
	}
	budget := retransmissionBudget(clusterSize)
	selected := make([]Update, 0, min(limit, len(q.order)))
	remaining := q.order[:0]
	for _, id := range q.order {
		entry, ok := q.entries[id]
		if !ok {
			continue
		}
		if entry.transmissions >= budget {
			delete(q.entries, id)
			continue
		}
		if len(selected) < limit {
			selected = append(selected, entry.update)
			entry.transmissions++
			if entry.transmissions >= budget {
				delete(q.entries, id)
				continue
			}
		}
		remaining = append(remaining, id)
	}
	q.order = remaining
	return selected
}

// Len reports the number of currently queued rumors.
func (q *GossipQueue) Len() int {
	q.mu.Lock()
	defer q.mu.Unlock()
	return len(q.entries)
}

func (q *GossipQueue) evictOldest() {
	for len(q.order) > 0 {
		oldest := q.order[0]
		q.order = q.order[1:]
		if _, ok := q.entries[oldest]; !ok {
			continue
		}
		delete(q.entries, oldest)
		return
	}
}

func retransmissionBudget(clusterSize int) int {
	if clusterSize <= 1 {
		return 1
	}
	return int(math.Ceil(math.Log2(float64(clusterSize)))) + 1
}
