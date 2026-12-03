// Package queue implements a durable, single-process at-least-once work queue.
package queue

import (
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"sort"
	"strings"
	"sync"
	"time"

	"durable-work-queue/internal/journal"
)

var (
	ErrInvalidRequest = errors.New("invalid queue request")
	ErrStaleLease     = errors.New("lease is stale")
	ErrClosed         = errors.New("queue is closed")
)

const (
	minimumVisibility = time.Millisecond
	maximumVisibility = 24 * time.Hour
	retryBase         = 100 * time.Millisecond
	retryMaximum      = 30 * time.Second
)

// Item is the public representation returned to workers and producers.
type Item struct {
	ID          string          `json:"id"`
	Key         string          `json:"key"`
	Payload     json.RawMessage `json:"payload"`
	Attempts    uint32          `json:"attempts"`
	Generation  uint64          `json:"generation"`
	Worker      string          `json:"worker,omitempty"`
	LeaseUntil  time.Time       `json:"lease_until,omitempty"`
	AvailableAt time.Time       `json:"available_at,omitempty"`
}

type state uint8

const (
	pending state = iota
	leased
	acknowledged
)

type entry struct {
	item     Item
	sequence uint64
	state    state
}

type record struct {
	Type       string `json:"type"`
	Sequence   uint64 `json:"sequence,omitempty"`
	Item       *Item  `json:"item,omitempty"`
	ID         string `json:"id,omitempty"`
	Generation uint64 `json:"generation,omitempty"`
}

// Queue serializes state transitions and synchronously journals every accepted
// enqueue, lease, acknowledgement, and visibility-expiry retry.
type Queue struct {
	mu      sync.Mutex
	log     *journal.Journal
	items   map[string]*entry
	dedup   map[string]string
	order   []string
	nextSeq uint64
	closed  bool
}

// Open opens a queue journal and reconstructs all queue state from it.
func Open(path string) (*Queue, error) {
	log, records, err := journal.Open(path)
	if err != nil {
		return nil, err
	}
	q := &Queue{
		log:   log,
		items: make(map[string]*entry),
		dedup: make(map[string]string),
	}
	for i, raw := range records {
		var r record
		if err := json.Unmarshal(raw, &r); err != nil {
			_ = log.Close()
			return nil, fmt.Errorf("decode journal record %d: %w", i+1, err)
		}
		if err := q.apply(r); err != nil {
			_ = log.Close()
			return nil, fmt.Errorf("replay journal record %d: %w", i+1, err)
		}
	}
	return q, nil
}

// Enqueue durably records a new item. Repeated keys return the original item
// without appending another record.
func (q *Queue) Enqueue(key string, payload json.RawMessage) (Item, bool, error) {
	if strings.TrimSpace(key) == "" || len(key) > 256 || !json.Valid(payload) {
		return Item{}, false, ErrInvalidRequest
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.closed {
		return Item{}, false, ErrClosed
	}
	if id, ok := q.dedup[key]; ok {
		return cloneItem(q.items[id].item), true, nil
	}
	if q.nextSeq == math.MaxUint64 {
		return Item{}, false, errors.New("queue sequence exhausted")
	}
	seq := q.nextSeq + 1
	item := Item{
		ID:          fmt.Sprintf("job-%016x", seq),
		Key:         key,
		Payload:     append(json.RawMessage(nil), payload...),
		AvailableAt: time.Now().UTC(),
	}
	r := record{Type: "enqueue", Sequence: seq, Item: &item}
	if err := q.append(r); err != nil {
		return Item{}, false, err
	}
	if err := q.apply(r); err != nil {
		return Item{}, false, fmt.Errorf("apply committed enqueue: %w", err)
	}
	return cloneItem(item), false, nil
}

// Lease returns the earliest available item and durably advances its fencing
// generation. A nil item means that no work is currently available.
func (q *Queue) Lease(worker string, visibility time.Duration) (*Item, error) {
	if strings.TrimSpace(worker) == "" || len(worker) > 256 || visibility < minimumVisibility || visibility > maximumVisibility {
		return nil, ErrInvalidRequest
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.closed {
		return nil, ErrClosed
	}
	now := time.Now().UTC()
	if err := q.reapExpired(now); err != nil {
		return nil, err
	}
	var candidates []*entry
	for _, id := range q.order {
		e := q.items[id]
		if e.state == pending && !e.item.AvailableAt.After(now) {
			candidates = append(candidates, e)
		}
	}
	if len(candidates) == 0 {
		return nil, nil
	}
	sort.Slice(candidates, func(i, j int) bool { return candidates[i].sequence < candidates[j].sequence })
	e := candidates[0]
	if e.item.Generation == math.MaxUint64 || e.item.Attempts == math.MaxUint32 {
		return nil, errors.New("lease counter exhausted")
	}
	item := cloneItem(e.item)
	item.Generation++
	item.Attempts++
	item.Worker = worker
	item.LeaseUntil = now.Add(visibility)
	item.AvailableAt = time.Time{}
	r := record{Type: "lease", Sequence: e.sequence, Item: &item}
	if err := q.append(r); err != nil {
		return nil, err
	}
	if err := q.apply(r); err != nil {
		return nil, fmt.Errorf("apply committed lease: %w", err)
	}
	leasedItem := cloneItem(item)
	return &leasedItem, nil
}

// Ack durably acknowledges only the current, unexpired lease held by worker.
func (q *Queue) Ack(id, worker string, generation uint64) error {
	if id == "" || worker == "" || generation == 0 {
		return ErrInvalidRequest
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.closed {
		return ErrClosed
	}
	if err := q.reapExpired(time.Now().UTC()); err != nil {
		return err
	}
	e := q.items[id]
	if e == nil || e.state != leased || e.item.Worker != worker || e.item.Generation != generation {
		return ErrStaleLease
	}
	r := record{Type: "ack", ID: id, Generation: generation}
	if err := q.append(r); err != nil {
		return err
	}
	if err := q.apply(r); err != nil {
		return fmt.Errorf("apply committed acknowledgement: %w", err)
	}
	return nil
}

// Close flushes and closes the journal. Calls can safely be repeated.
func (q *Queue) Close() error {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.closed {
		return nil
	}
	err := q.log.Close()
	q.closed = true
	return err
}

func (q *Queue) append(r record) error {
	data, err := json.Marshal(r)
	if err != nil {
		return err
	}
	return q.log.Append(data)
}

func (q *Queue) reapExpired(now time.Time) error {
	var expired []*entry
	for _, id := range q.order {
		e := q.items[id]
		if e.state == leased && !e.item.LeaseUntil.After(now) {
			expired = append(expired, e)
		}
	}
	sort.Slice(expired, func(i, j int) bool { return expired[i].sequence < expired[j].sequence })
	for _, e := range expired {
		item := cloneItem(e.item)
		expiredAt := item.LeaseUntil
		item.Worker = ""
		item.LeaseUntil = time.Time{}
		item.AvailableAt = expiredAt.Add(retryDelay(e.item.Attempts))
		r := record{Type: "retry", Sequence: e.sequence, Item: &item}
		if err := q.append(r); err != nil {
			return err
		}
		if err := q.apply(r); err != nil {
			return fmt.Errorf("apply committed retry: %w", err)
		}
	}
	return nil
}

func retryDelay(attempt uint32) time.Duration {
	delay := retryBase
	for i := uint32(1); i < attempt && delay < retryMaximum; i++ {
		if delay > retryMaximum/2 {
			return retryMaximum
		}
		delay *= 2
	}
	if delay > retryMaximum {
		return retryMaximum
	}
	return delay
}

func (q *Queue) apply(r record) error {
	switch r.Type {
	case "enqueue":
		if r.Item == nil || r.Sequence == 0 || r.Sequence != q.nextSeq+1 {
			return errors.New("invalid enqueue sequence")
		}
		item := cloneItem(*r.Item)
		if item.ID != fmt.Sprintf("job-%016x", r.Sequence) || item.Key == "" || len(item.Key) > 256 || !json.Valid(item.Payload) || item.Attempts != 0 || item.Generation != 0 || item.Worker != "" || !item.LeaseUntil.IsZero() || item.AvailableAt.IsZero() {
			return errors.New("invalid enqueued item")
		}
		if _, exists := q.dedup[item.Key]; exists {
			return errors.New("duplicate enqueue key in journal")
		}
		q.nextSeq = r.Sequence
		e := &entry{item: item, sequence: r.Sequence, state: pending}
		q.items[item.ID] = e
		q.dedup[item.Key] = item.ID
		q.order = append(q.order, item.ID)
	case "lease":
		if r.Item == nil || r.Sequence == 0 {
			return errors.New("invalid lease record")
		}
		e := q.items[r.Item.ID]
		item := cloneItem(*r.Item)
		if e == nil || e.sequence != r.Sequence || e.state != pending || e.item.Generation == math.MaxUint64 || e.item.Attempts == math.MaxUint32 || item.Key != e.item.Key || string(item.Payload) != string(e.item.Payload) || item.Generation != e.item.Generation+1 || item.Generation == 0 || item.Attempts != e.item.Attempts+1 || item.Attempts == 0 || item.Worker == "" || item.LeaseUntil.IsZero() || !item.AvailableAt.IsZero() {
			return errors.New("invalid lease transition")
		}
		e.item = item
		e.state = leased
	case "retry":
		if r.Item == nil || r.Sequence == 0 {
			return errors.New("invalid retry record")
		}
		e := q.items[r.Item.ID]
		item := cloneItem(*r.Item)
		if e == nil || e.sequence != r.Sequence || e.state != leased || item.Key != e.item.Key || string(item.Payload) != string(e.item.Payload) || item.Generation != e.item.Generation || item.Attempts != e.item.Attempts || item.Worker != "" || !item.LeaseUntil.IsZero() || !item.AvailableAt.Equal(e.item.LeaseUntil.Add(retryDelay(e.item.Attempts))) {
			return errors.New("invalid retry transition")
		}
		e.item = item
		e.state = pending
	case "ack":
		e := q.items[r.ID]
		if e == nil || e.state != leased || e.item.Generation != r.Generation || r.Generation == 0 {
			return errors.New("invalid acknowledgement transition")
		}
		e.state = acknowledged
		e.item.Worker = ""
		e.item.LeaseUntil = time.Time{}
	default:
		return fmt.Errorf("unknown record type %q", r.Type)
	}
	return nil
}

func cloneItem(item Item) Item {
	item.Payload = append(json.RawMessage(nil), item.Payload...)
	return item
}
