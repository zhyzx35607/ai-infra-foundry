package mux

import (
	"context"
	"errors"
	"sync"
	"sync/atomic"
)

var ErrSlowConsumer = errors.New("slow consumer queue full")

type OverflowPolicy int

const (
	Block OverflowPolicy = iota
	DropNewest
	CancelSlowClient
)

type Config struct {
	QueueBytes   int
	ReplayEvents int
	Policy       OverflowPolicy
}

type Event struct {
	ID     string
	Source string
	Event  string
	Data   string
	Retry  int
}

type Counters struct {
	QueuedBytes  atomic.Int64
	Dropped      atomic.Int64
	ReplayEvents atomic.Int64
	ReplayGaps   atomic.Int64
	Published    atomic.Int64
	LatencyNanos atomic.Int64
}

type Snapshot struct{ QueuedBytes, Dropped, ReplayEvents, ReplayGaps, Published, LatencyNanos int64 }

func (c *Counters) Snapshot() Snapshot {
	return Snapshot{c.QueuedBytes.Load(), c.Dropped.Load(), c.ReplayEvents.Load(), c.ReplayGaps.Load(), c.Published.Load(), c.LatencyNanos.Load()}
}

type entry struct {
	event Event
	size  int
}
type Replay struct {
	Events         []Event
	Gap            bool
	Oldest, Latest uint64
}

type Multiplexer struct {
	publishMu sync.Mutex
	mu        sync.Mutex
	next      uint64
	queue     []Event
	capacity  int
	subs      map[*Subscription]struct{}
	counters  *Counters
}

func New(cfg Config, counters *Counters) *Multiplexer {
	if cfg.ReplayEvents <= 0 {
		cfg.ReplayEvents = 1024
	}
	if counters == nil {
		counters = &Counters{}
	}
	return &Multiplexer{capacity: cfg.ReplayEvents, subs: make(map[*Subscription]struct{}), counters: counters}
}

type Subscription struct {
	ctx         context.Context
	cancel      context.CancelFunc
	mu          sync.Mutex
	queue       []entry
	queued, max int
	policy      OverflowPolicy
	notify      chan struct{}
	done        chan struct{}
	closed      bool
	counters    *Counters
}

func (m *Multiplexer) Subscribe(ctx context.Context, queueBytes int, policy OverflowPolicy, lastID string) (*Subscription, Replay, error) {
	if queueBytes <= 0 {
		queueBytes = 64 << 10
	}
	requested, err := parseID(lastID)
	if err != nil {
		return nil, Replay{}, err
	}
	subCtx, cancel := context.WithCancel(ctx)
	s := &Subscription{ctx: subCtx, cancel: cancel, max: queueBytes, policy: policy, notify: make(chan struct{}, 1), done: make(chan struct{}), counters: m.counters}
	m.mu.Lock()
	replay := m.resumeLocked(requested)
	m.subs[s] = struct{}{}
	m.mu.Unlock()
	return s, replay, nil
}

func (m *Multiplexer) Unsubscribe(s *Subscription) {
	m.mu.Lock()
	delete(m.subs, s)
	m.mu.Unlock()
	s.Close()
}

func (m *Multiplexer) Publish(ctx context.Context, source string, e Event) error {
	m.publishMu.Lock()
	defer m.publishMu.Unlock()
	m.mu.Lock()
	m.next++
	e.ID = formatID(m.next)
	e.Source = source
	m.queue = append(m.queue, e)
	if len(m.queue) > m.capacity {
		copy(m.queue, m.queue[len(m.queue)-m.capacity:])
		m.queue = m.queue[:m.capacity]
	}
	subs := make([]*Subscription, 0, len(m.subs))
	for s := range m.subs {
		subs = append(subs, s)
	}
	m.counters.Published.Add(1)
	m.mu.Unlock()
	for _, s := range subs {
		if err := s.Publish(ctx, e); err != nil && !errors.Is(err, ErrSlowConsumer) {
			return err
		}
	}
	return nil
}

func (m *Multiplexer) Resume(lastID string) (Replay, error) {
	requested, err := parseID(lastID)
	if err != nil {
		return Replay{}, err
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.resumeLocked(requested), nil
}

func (m *Multiplexer) resumeLocked(requested uint64) Replay {
	r := Replay{Latest: m.next}
	if len(m.queue) == 0 {
		return r
	}
	r.Oldest, _ = parseID(m.queue[0].ID)
	if requested < r.Oldest-1 {
		r.Gap = true
		requested = r.Oldest - 1
	}
	for _, e := range m.queue {
		id, _ := parseID(e.ID)
		if id > requested {
			r.Events = append(r.Events, e)
		}
	}
	if r.Gap {
		m.counters.ReplayGaps.Add(1)
	}
	m.counters.ReplayEvents.Add(int64(len(r.Events)))
	return r
}

func (s *Subscription) Context() context.Context { return s.ctx }
func (s *Subscription) Close() {
	s.mu.Lock()
	if !s.closed {
		s.closed = true
		s.cancel()
		close(s.done)
		s.counters.QueuedBytes.Add(-int64(s.queued))
		s.queued = 0
		s.queue = nil
	}
	s.mu.Unlock()
}
func (s *Subscription) Publish(ctx context.Context, e Event) error {
	size := len(e.Data) + len(e.Event) + len(e.Source) + len(e.ID) + 64
	for {
		s.mu.Lock()
		if s.closed {
			s.mu.Unlock()
			return context.Canceled
		}
		if size <= s.max && s.queued+size <= s.max {
			s.queue = append(s.queue, entry{e, size})
			s.queued += size
			s.counters.QueuedBytes.Add(int64(size))
			s.mu.Unlock()
			select {
			case s.notify <- struct{}{}:
			default:
			}
			return nil
		}
		if s.policy == DropNewest {
			s.counters.Dropped.Add(1)
			s.mu.Unlock()
			return ErrSlowConsumer
		}
		if s.policy == CancelSlowClient || size > s.max {
			s.counters.Dropped.Add(1)
			s.mu.Unlock()
			s.Close()
			return ErrSlowConsumer
		}
		s.mu.Unlock()
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-s.ctx.Done():
			return s.ctx.Err()
		case <-s.notify:
		}
	}
}

func (s *Subscription) Next(ctx context.Context) (Event, error) {
	for {
		s.mu.Lock()
		if len(s.queue) > 0 {
			it := s.queue[0]
			s.queue[0] = entry{}
			s.queue = s.queue[1:]
			s.queued -= it.size
			s.counters.QueuedBytes.Add(-int64(it.size))
			s.mu.Unlock()
			select {
			case s.notify <- struct{}{}:
			default:
			}
			return it.event, nil
		}
		closed := s.closed
		s.mu.Unlock()
		if closed {
			return Event{}, context.Canceled
		}
		select {
		case <-ctx.Done():
			return Event{}, ctx.Err()
		case <-s.ctx.Done():
			return Event{}, s.ctx.Err()
		case <-s.notify:
		}
	}
}
