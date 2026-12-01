// Package gateway provides an in-process, bounded MCP session gateway core.
package gateway

import (
	"context"
	"errors"
	"fmt"
	"sync"
	"sync/atomic"
	"time"
)

var (
	ErrSessionNotFound = errors.New("session not found")
	ErrSessionExpired  = errors.New("session expired")
	ErrResumeCursor    = errors.New("invalid resume cursor")
	ErrBackpressure    = errors.New("session event buffer is full")
	ErrRequestLimit    = errors.New("session request limit reached")
)

type Limits struct {
	EventBuffer int
	MaxInFlight int
	IdleTimeout time.Duration
}

func (l Limits) normalized() Limits {
	if l.EventBuffer <= 0 {
		l.EventBuffer = 256
	}
	if l.MaxInFlight <= 0 {
		l.MaxInFlight = 32
	}
	if l.IdleTimeout <= 0 {
		l.IdleTimeout = 30 * time.Minute
	}
	return l
}

type Event struct {
	Cursor uint64    `json:"cursor"`
	Type   string    `json:"type"`
	Data   any       `json:"data,omitempty"`
	At     time.Time `json:"at"`
}
type Replay struct {
	Events       []Event `json:"events"`
	Gap          bool    `json:"gap"`
	OldestCursor uint64  `json:"oldest_cursor"`
	LatestCursor uint64  `json:"latest_cursor"`
}

type Session struct {
	ID         string
	mu         sync.Mutex
	limits     Limits
	events     []Event
	nextCursor uint64
	lastActive time.Time
	closed     bool
	inflight   int
	requests   map[string]context.CancelFunc
	changed    chan struct{}
}

func newSession(id string, limits Limits) *Session {
	limits = limits.normalized()
	return &Session{ID: id, limits: limits, events: make([]Event, 0, limits.EventBuffer), lastActive: time.Now(), requests: make(map[string]context.CancelFunc), changed: make(chan struct{})}
}
func (s *Session) touchLocked()  { s.lastActive = time.Now() }
func (s *Session) signalLocked() { close(s.changed); s.changed = make(chan struct{}) }

// Publish appends an event unless doing so would exceed the configured buffer.
// Events are never silently dropped from an active session.
func (s *Session) Publish(kind string, data any) (Event, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return Event{}, ErrSessionExpired
	}
	if len(s.events) == s.limits.EventBuffer {
		return Event{}, ErrBackpressure
	}
	s.nextCursor++
	e := Event{Cursor: s.nextCursor, Type: kind, Data: data, At: time.Now().UTC()}
	s.events = append(s.events, e)
	s.touchLocked()
	s.signalLocked()
	return e, nil
}

// Resume returns events strictly after cursor. Cursor zero requests the full retained window.
func (s *Session) Resume(cursor uint64) (Replay, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.resumeLocked(cursor)
}

func (s *Session) resumeLocked(cursor uint64) (Replay, error) {
	if s.closed {
		return Replay{}, ErrSessionExpired
	}
	latest := s.nextCursor
	oldest := latest + 1
	if len(s.events) > 0 {
		oldest = s.events[0].Cursor
	}
	if cursor > latest {
		return Replay{}, fmt.Errorf("%w: %d exceeds latest %d", ErrResumeCursor, cursor, latest)
	}
	gap := oldest > 0 && cursor < oldest-1
	var out []Event
	for _, e := range s.events {
		if e.Cursor > cursor {
			out = append(out, e)
		}
	}
	s.touchLocked()
	return Replay{Events: out, Gap: gap, OldestCursor: oldest, LatestCursor: latest}, nil
}

// WaitResume waits for an event after cursor or context cancellation.
func (s *Session) WaitResume(ctx context.Context, cursor uint64) (Replay, error) {
	for {
		s.mu.Lock()
		r, err := s.resumeLocked(cursor)
		if err != nil || len(r.Events) > 0 || r.Gap {
			s.mu.Unlock()
			return r, err
		}
		ch := s.changed
		s.mu.Unlock()
		select {
		case <-ctx.Done():
			return Replay{}, ctx.Err()
		case <-ch:
		}
	}
}
func (s *Session) Expired(now time.Time) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.closed || (s.inflight == 0 && now.Sub(s.lastActive) >= s.limits.IdleTimeout)
}
func (s *Session) close() {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return
	}
	s.closed = true
	for id, cancel := range s.requests {
		cancel()
		delete(s.requests, id)
	}
	s.signalLocked()
}

// Acknowledge releases retained events through cursor. A later resume before
// the released range reports a gap with the oldest cursor still available.
func (s *Session) Acknowledge(cursor uint64) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return ErrSessionExpired
	}
	if cursor > s.nextCursor {
		return fmt.Errorf("%w: %d exceeds latest %d", ErrResumeCursor, cursor, s.nextCursor)
	}
	first := 0
	for first < len(s.events) && s.events[first].Cursor <= cursor {
		first++
	}
	if first > 0 {
		copy(s.events, s.events[first:])
		s.events = s.events[:len(s.events)-first]
	}
	s.touchLocked()
	return nil
}

type SessionManager struct {
	mu       sync.RWMutex
	limits   Limits
	sessions map[string]*Session
	sequence atomic.Uint64
}

func NewSessionManager(limits Limits) *SessionManager {
	return &SessionManager{limits: limits.normalized(), sessions: make(map[string]*Session)}
}
func (m *SessionManager) Create() *Session {
	id := fmt.Sprintf("s-%016x", m.sequence.Add(1))
	s := newSession(id, m.limits)
	m.mu.Lock()
	m.sessions[id] = s
	m.mu.Unlock()
	return s
}
func (m *SessionManager) Get(id string) (*Session, error) {
	m.mu.RLock()
	s := m.sessions[id]
	m.mu.RUnlock()
	if s == nil {
		return nil, ErrSessionNotFound
	}
	if s.Expired(time.Now()) {
		m.Remove(id)
		return nil, ErrSessionExpired
	}
	return s, nil
}
func (m *SessionManager) Remove(id string) {
	m.mu.Lock()
	s := m.sessions[id]
	delete(m.sessions, id)
	m.mu.Unlock()
	if s != nil {
		s.close()
	}
}

// ExpireIdle removes sessions whose idle timeout elapsed.
func (m *SessionManager) ExpireIdle(now time.Time) int {
	m.mu.Lock()
	var expired []*Session
	for id, s := range m.sessions {
		if s.Expired(now) {
			delete(m.sessions, id)
			expired = append(expired, s)
		}
	}
	m.mu.Unlock()
	for _, s := range expired {
		s.close()
	}
	return len(expired)
}

type Request struct {
	ID        string
	SessionID string
	Method    string
	Params    any
}
type Upstream interface {
	Call(context.Context, Request) (any, error)
}
type Response struct {
	RequestID string
	Result    any
	Err       error
}

var globalRequestSequence atomic.Uint64

// Call correlates one request with its result and propagates cancellation upstream.
func (s *Session) Call(ctx context.Context, upstream Upstream, method string, params any) (any, error) {
	if upstream == nil {
		return nil, errors.New("nil upstream")
	}
	id := fmt.Sprintf("%s-r-%016x", s.ID, globalRequestSequence.Add(1))
	callCtx, cancel := context.WithCancel(ctx)
	s.mu.Lock()
	if s.closed {
		s.mu.Unlock()
		cancel()
		return nil, ErrSessionExpired
	}
	if s.inflight >= s.limits.MaxInFlight {
		s.mu.Unlock()
		cancel()
		return nil, ErrRequestLimit
	}
	s.inflight++
	s.requests[id] = cancel
	s.touchLocked()
	s.mu.Unlock()
	defer func() {
		cancel()
		s.mu.Lock()
		delete(s.requests, id)
		s.inflight--
		s.touchLocked()
		s.mu.Unlock()
	}()
	return upstream.Call(callCtx, Request{ID: id, SessionID: s.ID, Method: method, Params: params})
}

// Transport abstracts an MCP-compatible upstream connection. Implementations must honor context cancellation.
type Transport interface {
	Upstream
	Close() error
}
