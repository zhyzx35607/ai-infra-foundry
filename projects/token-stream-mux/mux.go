package mux

import (
	"context"
	"errors"
	"io"
	"sync"
	"sync/atomic"
)

type SlowPolicy int

const (
	Block SlowPolicy = iota
	DropSlowClient
	CancelSlowClient
)

var ErrSlowConsumer = errors.New("slow consumer queue full")

type Config struct {
	QueueBytes int
	Policy     SlowPolicy
}
type Counters struct{ QueuedBytes, BlockedWrites, Cancellations, FramingErrors, CompletedStreams atomic.Int64 }
type Snapshot struct{ QueuedBytes, BlockedWrites, Cancellations, FramingErrors, CompletedStreams int64 }

func (c *Counters) Snapshot() Snapshot {
	return Snapshot{c.QueuedBytes.Load(), c.BlockedWrites.Load(), c.Cancellations.Load(), c.FramingErrors.Load(), c.CompletedStreams.Load()}
}

type item struct{ b []byte }
type Stream struct {
	ctx      context.Context
	cancel   context.CancelFunc
	ch       chan item
	max      int
	policy   SlowPolicy
	counters *Counters
	mu       sync.Mutex
	queued   int
	notify   chan struct{}
	once     sync.Once
	done     chan struct{}
	finished bool
}

func NewStream(parent context.Context, cfg Config, counters *Counters) *Stream {
	if cfg.QueueBytes <= 0 {
		cfg.QueueBytes = 64 << 10
	}
	if counters == nil {
		counters = &Counters{}
	}
	ctx, cancel := context.WithCancel(parent)
	return &Stream{ctx: ctx, cancel: cancel, ch: make(chan item), max: cfg.QueueBytes, policy: cfg.Policy, counters: counters, done: make(chan struct{}), notify: make(chan struct{}, 1)}
}
func (s *Stream) Context() context.Context { return s.ctx }
func (s *Stream) Cancel()                  { s.counters.Cancellations.Add(1); s.close() }
func (s *Stream) close()                   { s.once.Do(func() { s.cancel(); close(s.done) }) }
func (s *Stream) Publish(ctx context.Context, b []byte) error {
	if len(b) > s.max {
		return s.overflow()
	}
	for {
		s.mu.Lock()
		if s.finished {
			s.mu.Unlock()
			return context.Canceled
		}
		if s.queued+len(b) <= s.max {
			cp := append([]byte(nil), b...)
			s.queued += len(cp)
			s.counters.QueuedBytes.Add(int64(len(cp)))
			s.mu.Unlock()
			select {
			case s.ch <- item{cp}:
				return nil
			case <-ctx.Done():
				s.release(len(cp))
				return ctx.Err()
			case <-s.ctx.Done():
				s.release(len(cp))
				return s.ctx.Err()
			}
		}
		s.mu.Unlock()
		if s.policy != Block {
			return s.overflow()
		}
		s.counters.BlockedWrites.Add(1)
		select {
		case <-ctx.Done():
			s.counters.BlockedWrites.Add(-1)
			return ctx.Err()
		case <-s.ctx.Done():
			s.counters.BlockedWrites.Add(-1)
			return s.ctx.Err()
		case <-s.notify:
			s.counters.BlockedWrites.Add(-1)
		}
	}
}
func (s *Stream) overflow() error {
	if s.policy != Block {
		s.Cancel()
	}
	return ErrSlowConsumer
}
func (s *Stream) release(n int) {
	s.mu.Lock()
	s.queued -= n
	s.mu.Unlock()
	s.counters.QueuedBytes.Add(-int64(n))
	select {
	case s.notify <- struct{}{}:
	default:
	}
}
func (s *Stream) finish() {
	s.mu.Lock()
	s.finished = true
	s.mu.Unlock()
	s.counters.CompletedStreams.Add(1)
	select {
	case s.notify <- struct{}{}:
	default:
	}
}
func (s *Stream) Complete() { s.finish() }
func (s *Stream) Relay(ctx context.Context, w io.Writer) error {
	defer s.close()
	for {
		select {
		case <-ctx.Done():
			s.counters.Cancellations.Add(1)
			return ctx.Err()
		case <-s.ctx.Done():
			return s.ctx.Err()
		case it := <-s.ch:
			n, err := w.Write(it.b)
			s.release(len(it.b))
			if err != nil {
				return err
			}
			if n != len(it.b) {
				return io.ErrShortWrite
			}
		}
		s.mu.Lock()
		finished, empty := s.finished, s.queued == 0
		s.mu.Unlock()
		if finished && empty {
			return nil
		}
	}
}
