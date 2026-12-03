// Package scheduler admits bounded inference work and combines compatible
// requests into non-preemptive batches.
package scheduler

import (
	"context"
	"errors"
	"fmt"
	"sort"
	"sync"
	"time"
)

var (
	// ErrQueueFull is returned when the bounded waiting queue has no capacity.
	ErrQueueFull = errors.New("scheduler queue is full")
	// ErrDuplicateRequest is returned while an ID is already queued or running.
	ErrDuplicateRequest = errors.New("request ID is already active")
	// ErrClosed is returned after the scheduler has begun shutting down.
	ErrClosed = errors.New("scheduler is closed")
	// ErrInvalidRequest is returned for a request missing required identifiers.
	ErrInvalidRequest = errors.New("request ID, tenant, and compatibility key are required")
	// ErrInvalidBackendResult identifies a malformed backend response.
	ErrInvalidBackendResult = errors.New("backend returned an invalid result set")
)

// Request contains the scheduling metadata and one inference input.
// A zero Deadline means that the request has no scheduler deadline.
type Request struct {
	ID               string    `json:"id"`
	Tenant           string    `json:"tenant"`
	CompatibilityKey string    `json:"compatibility_key"`
	Deadline         time.Time `json:"deadline,omitempty"`
	Input            []float64 `json:"input"`
}

// Result contains the output belonging to one request ID.
type Result struct {
	ID     string    `json:"id"`
	Output []float64 `json:"output"`
}

// Backend executes one homogeneous batch. Results may be returned in any
// order, but each submitted ID must appear exactly once.
type Backend interface {
	Infer(context.Context, []Request) ([]Result, error)
}

// Config controls admission, batching, and tenant service allocation.
type Config struct {
	MaxQueue      int
	MaxBatchSize  int
	MaxWait       time.Duration
	TenantQuantum int
}

// Stats is an instantaneous queue snapshot plus cumulative service counters.
type Stats struct {
	QueueDepth       int               `json:"queue_depth"`
	QueueCapacity    int               `json:"queue_capacity"`
	InFlight         int               `json:"in_flight"`
	Accepted         uint64            `json:"accepted"`
	Rejected         uint64            `json:"rejected"`
	Cancelled        uint64            `json:"cancelled"`
	DeadlineMisses   uint64            `json:"deadline_misses"`
	Batches          uint64            `json:"batches"`
	RequestsExecuted uint64            `json:"requests_executed"`
	QueueDelayTotal  time.Duration     `json:"queue_delay_total"`
	QueueDelayCount  uint64            `json:"queue_delay_count"`
	BatchSizeTotal   uint64            `json:"batch_size_total"`
	TenantService    map[string]uint64 `json:"tenant_service"`
}

type entryState uint8

const (
	entryQueued entryState = iota
	entryInFlight
	entryFinished
)

type queueEntry struct {
	request          Request
	result           chan completion
	enqueuedAt       time.Time
	sequence         uint64
	state            entryState
	deadlineRecorded bool
}

type completion struct {
	result Result
	err    error
}

type tenantQueue struct {
	id      string
	queues  map[string][]*queueEntry
	deficit int
}

// Scheduler owns a bounded waiting queue and a single non-preemptive worker.
// Once a batch enters Backend.Infer, caller cancellation or request deadlines
// affect only that caller's wait. The batch continues for every other member.
type Scheduler struct {
	mu sync.Mutex

	config  Config
	backend Backend

	pending  map[string]*queueEntry
	inFlight map[string]*queueEntry
	tenants  map[string]*tenantQueue
	order    []string
	cursor   int
	nextSeq  uint64

	notify chan struct{}
	done   chan struct{}
	closed bool

	stats Stats
}

// New validates configuration and starts the scheduler worker.
func New(config Config, backend Backend) (*Scheduler, error) {
	if config.MaxQueue < 1 {
		return nil, errors.New("MaxQueue must be positive")
	}
	if config.MaxBatchSize < 1 {
		return nil, errors.New("MaxBatchSize must be positive")
	}
	if config.MaxWait < 0 {
		return nil, errors.New("MaxWait must not be negative")
	}
	if config.TenantQuantum < 0 {
		return nil, errors.New("TenantQuantum must not be negative")
	}
	if backend == nil {
		return nil, errors.New("backend is required")
	}
	if config.TenantQuantum == 0 {
		config.TenantQuantum = 1
	}

	s := &Scheduler{
		config:   config,
		backend:  backend,
		pending:  make(map[string]*queueEntry),
		inFlight: make(map[string]*queueEntry),
		tenants:  make(map[string]*tenantQueue),
		notify:   make(chan struct{}, 1),
		done:     make(chan struct{}),
		stats: Stats{
			QueueCapacity: config.MaxQueue,
			TenantService: make(map[string]uint64),
		},
	}
	go s.run()
	return s, nil
}

// Submit waits for one result. If the request is still queued when its context
// is cancelled or expires, it is removed and will never reach the backend.
func (s *Scheduler) Submit(ctx context.Context, request Request) (Result, error) {
	if ctx == nil {
		return Result{}, errors.New("context is required")
	}
	if request.ID == "" || request.Tenant == "" || request.CompatibilityKey == "" {
		s.mu.Lock()
		s.stats.Rejected++
		s.mu.Unlock()
		return Result{}, ErrInvalidRequest
	}

	waitContext := ctx
	var cancel context.CancelFunc
	if !request.Deadline.IsZero() {
		waitContext, cancel = context.WithDeadline(ctx, request.Deadline)
		defer cancel()
	}
	now := time.Now()
	if !request.Deadline.IsZero() && !request.Deadline.After(now) {
		s.mu.Lock()
		s.stats.Rejected++
		s.stats.DeadlineMisses++
		s.mu.Unlock()
		return Result{}, context.DeadlineExceeded
	}
	if err := waitContext.Err(); err != nil {
		return Result{}, err
	}

	request.Input = append([]float64(nil), request.Input...)
	e := &queueEntry{
		request:    request,
		result:     make(chan completion, 1),
		enqueuedAt: now,
		state:      entryQueued,
	}

	s.mu.Lock()
	if s.closed {
		s.stats.Rejected++
		s.mu.Unlock()
		return Result{}, ErrClosed
	}
	if _, exists := s.pending[request.ID]; exists {
		s.stats.Rejected++
		s.mu.Unlock()
		return Result{}, ErrDuplicateRequest
	}
	if _, exists := s.inFlight[request.ID]; exists {
		s.stats.Rejected++
		s.mu.Unlock()
		return Result{}, ErrDuplicateRequest
	}
	if len(s.pending) >= s.config.MaxQueue {
		s.stats.Rejected++
		s.mu.Unlock()
		return Result{}, ErrQueueFull
	}
	s.nextSeq++
	e.sequence = s.nextSeq
	s.pending[request.ID] = e
	s.enqueueLocked(e)
	s.stats.Accepted++
	s.signalLocked()
	s.mu.Unlock()

	select {
	case answer := <-e.result:
		return cloneResult(answer.result), answer.err
	case <-waitContext.Done():
		err := waitContext.Err()
		s.mu.Lock()
		switch e.state {
		case entryQueued:
			s.removeQueuedLocked(e)
			if errors.Is(err, context.DeadlineExceeded) {
				s.recordDeadlineMissLocked(e)
			} else {
				s.stats.Cancelled++
			}
			e.state = entryFinished
			s.signalLocked()
			s.mu.Unlock()
			return Result{}, err
		case entryInFlight:
			if errors.Is(err, context.DeadlineExceeded) {
				s.recordDeadlineMissLocked(e)
			}
			s.mu.Unlock()
			return Result{}, err
		case entryFinished:
			answer := <-e.result
			s.mu.Unlock()
			return cloneResult(answer.result), answer.err
		default:
			s.mu.Unlock()
			return Result{}, err
		}
	}
}

// Stats returns counters and queue depth at the time of the call.
func (s *Scheduler) Stats() Stats {
	s.mu.Lock()
	defer s.mu.Unlock()
	stats := s.stats
	stats.QueueDepth = len(s.pending)
	stats.InFlight = len(s.inFlight)
	stats.TenantService = make(map[string]uint64, len(s.stats.TenantService))
	for tenant, count := range s.stats.TenantService {
		stats.TenantService[tenant] = count
	}
	return stats
}

// Close stops admission, drains queued requests in batches, and waits for the
// current and queued backend work to complete. Running batches are non-preemptive.
func (s *Scheduler) Close() error {
	s.mu.Lock()
	if !s.closed {
		s.closed = true
		s.signalLocked()
	}
	s.mu.Unlock()
	<-s.done
	return nil
}

func (s *Scheduler) enqueueLocked(e *queueEntry) {
	tenant := s.tenants[e.request.Tenant]
	if tenant == nil {
		tenant = &tenantQueue{id: e.request.Tenant, queues: make(map[string][]*queueEntry)}
		s.tenants[e.request.Tenant] = tenant
		s.order = append(s.order, e.request.Tenant)
	}
	key := e.request.CompatibilityKey
	tenant.queues[key] = append(tenant.queues[key], e)
}

func (s *Scheduler) removeQueuedLocked(e *queueEntry) {
	delete(s.pending, e.request.ID)
	tenant := s.tenants[e.request.Tenant]
	if tenant == nil {
		return
	}
	key := e.request.CompatibilityKey
	queue := tenant.queues[key]
	for index, candidate := range queue {
		if candidate == e {
			queue = append(queue[:index], queue[index+1:]...)
			break
		}
	}
	if len(queue) == 0 {
		delete(tenant.queues, key)
	} else {
		tenant.queues[key] = queue
	}
	if len(tenant.queues) == 0 {
		s.removeTenantLocked(tenant.id)
	}
}

func (s *Scheduler) removeTenantLocked(tenantID string) {
	index := -1
	for i, candidate := range s.order {
		if candidate == tenantID {
			index = i
			break
		}
	}
	if index < 0 {
		return
	}
	delete(s.tenants, tenantID)
	s.order = append(s.order[:index], s.order[index+1:]...)
	if index < s.cursor {
		s.cursor--
	}
	if len(s.order) == 0 || s.cursor >= len(s.order) {
		s.cursor = 0
	}
}

func (s *Scheduler) signalLocked() {
	select {
	case s.notify <- struct{}{}:
	default:
	}
}

func (s *Scheduler) run() {
	defer close(s.done)
	for {
		s.mu.Lock()
		s.expireQueuedLocked(time.Now())
		if len(s.pending) == 0 {
			if s.closed {
				s.mu.Unlock()
				return
			}
			s.mu.Unlock()
			<-s.notify
			continue
		}

		plan, nextCursor, deficits := s.planBatchLocked()
		now := time.Now()
		readyAt := s.batchReadyAt(plan)
		if s.closed || len(plan) >= s.config.MaxBatchSize || s.config.MaxWait == 0 || !readyAt.After(now) {
			batch := s.dispatchLocked(plan, nextCursor, deficits, now)
			s.mu.Unlock()
			s.execute(batch)
			continue
		}
		wakeAt := readyAt
		if deadline := s.earliestDeadlineLocked(); !deadline.IsZero() && deadline.Before(wakeAt) {
			wakeAt = deadline
		}
		wait := time.Until(wakeAt)
		s.mu.Unlock()
		if wait <= 0 {
			continue
		}
		timer := time.NewTimer(wait)
		select {
		case <-s.notify:
			if !timer.Stop() {
				select {
				case <-timer.C:
				default:
				}
			}
		case <-timer.C:
		}
	}
}

func (s *Scheduler) expireQueuedLocked(now time.Time) {
	var expired []*queueEntry
	for _, e := range s.pending {
		if !e.request.Deadline.IsZero() && !e.request.Deadline.After(now) {
			expired = append(expired, e)
		}
	}
	for _, e := range expired {
		s.removeQueuedLocked(e)
		s.recordDeadlineMissLocked(e)
		e.state = entryFinished
		e.result <- completion{err: context.DeadlineExceeded}
	}
}

func (s *Scheduler) planBatchLocked() ([]*queueEntry, int, map[string]int) {
	deficits := make(map[string]int, len(s.tenants))
	for id, tenant := range s.tenants {
		deficits[id] = tenant.deficit
	}
	cursor := s.cursor
	planned := make(map[*queueEntry]bool, s.config.MaxBatchSize)
	first, next := s.pickLocked(nil, planned, deficits, cursor)
	if first == nil {
		return nil, cursor, deficits
	}
	batch := []*queueEntry{first}
	planned[first] = true
	cursor = next
	compatibilityKey := first.request.CompatibilityKey
	for len(batch) < s.config.MaxBatchSize {
		e, following := s.pickLocked(&compatibilityKey, planned, deficits, cursor)
		if e == nil {
			break
		}
		batch = append(batch, e)
		planned[e] = true
		cursor = following
	}
	return batch, cursor, deficits
}

func (s *Scheduler) pickLocked(compatibilityKey *string, planned map[*queueEntry]bool, deficits map[string]int, cursor int) (*queueEntry, int) {
	if len(s.order) == 0 {
		return nil, 0
	}
	if cursor >= len(s.order) {
		cursor = 0
	}
	for offset := 0; offset < len(s.order); offset++ {
		index := (cursor + offset) % len(s.order)
		tenantID := s.order[index]
		tenant := s.tenants[tenantID]
		candidate := earliestQueued(tenant, compatibilityKey, planned)
		if candidate == nil {
			continue
		}
		deficit := deficits[tenantID]
		if deficit <= 0 {
			deficit = s.config.TenantQuantum
		}
		deficit--
		deficits[tenantID] = deficit
		if deficit == 0 {
			return candidate, (index + 1) % len(s.order)
		}
		return candidate, index
	}
	return nil, cursor
}

func earliestQueued(tenant *tenantQueue, compatibilityKey *string, planned map[*queueEntry]bool) *queueEntry {
	var earliest *queueEntry
	for key, queue := range tenant.queues {
		if compatibilityKey != nil && key != *compatibilityKey {
			continue
		}
		for _, candidate := range queue {
			if planned[candidate] {
				continue
			}
			if earliest == nil || earlier(candidate, earliest) {
				earliest = candidate
			}
		}
	}
	return earliest
}

func earlier(left, right *queueEntry) bool {
	leftDeadline := left.request.Deadline
	rightDeadline := right.request.Deadline
	if leftDeadline.IsZero() != rightDeadline.IsZero() {
		return !leftDeadline.IsZero()
	}
	if !leftDeadline.IsZero() && !leftDeadline.Equal(rightDeadline) {
		return leftDeadline.Before(rightDeadline)
	}
	return left.sequence < right.sequence
}

func (s *Scheduler) batchReadyAt(batch []*queueEntry) time.Time {
	var readyAt time.Time
	for _, e := range batch {
		candidate := e.enqueuedAt.Add(s.config.MaxWait)
		if readyAt.IsZero() || candidate.Before(readyAt) {
			readyAt = candidate
		}
	}
	return readyAt
}

func (s *Scheduler) earliestDeadlineLocked() time.Time {
	var earliest time.Time
	for _, e := range s.pending {
		deadline := e.request.Deadline
		if !deadline.IsZero() && (earliest.IsZero() || deadline.Before(earliest)) {
			earliest = deadline
		}
	}
	return earliest
}

func (s *Scheduler) dispatchLocked(batch []*queueEntry, nextCursor int, deficits map[string]int, now time.Time) []*queueEntry {
	for id, deficit := range deficits {
		if tenant := s.tenants[id]; tenant != nil {
			tenant.deficit = deficit
		}
	}
	s.cursor = nextCursor
	if len(s.order) > 0 && s.cursor >= len(s.order) {
		s.cursor = 0
	}
	for _, e := range batch {
		s.removeQueuedLocked(e)
		e.state = entryInFlight
		s.inFlight[e.request.ID] = e
		s.stats.QueueDelayTotal += now.Sub(e.enqueuedAt)
		s.stats.QueueDelayCount++
		s.stats.TenantService[e.request.Tenant]++
	}
	s.stats.Batches++
	s.stats.BatchSizeTotal += uint64(len(batch))
	s.stats.RequestsExecuted += uint64(len(batch))
	return batch
}

func (s *Scheduler) execute(batch []*queueEntry) {
	requests := make([]Request, len(batch))
	for i, e := range batch {
		requests[i] = cloneRequest(e.request)
	}
	results, err := s.backend.Infer(context.Background(), requests)
	var byID map[string]Result
	if err == nil {
		byID, err = validateResults(requests, results)
	}

	now := time.Now()
	s.mu.Lock()
	for _, e := range batch {
		delete(s.inFlight, e.request.ID)
		if !e.request.Deadline.IsZero() && !e.request.Deadline.After(now) {
			s.recordDeadlineMissLocked(e)
		}
		answer := completion{err: err}
		if err == nil {
			answer.result = cloneResult(byID[e.request.ID])
		}
		e.state = entryFinished
		e.result <- answer
	}
	s.mu.Unlock()
}

func validateResults(requests []Request, results []Result) (map[string]Result, error) {
	if len(results) != len(requests) {
		return nil, fmt.Errorf("%w: got %d results for %d requests", ErrInvalidBackendResult, len(results), len(requests))
	}
	expected := make(map[string]struct{}, len(requests))
	for _, request := range requests {
		expected[request.ID] = struct{}{}
	}
	byID := make(map[string]Result, len(results))
	for _, result := range results {
		if _, ok := expected[result.ID]; !ok {
			return nil, fmt.Errorf("%w: unexpected request ID %q", ErrInvalidBackendResult, result.ID)
		}
		if _, duplicate := byID[result.ID]; duplicate {
			return nil, fmt.Errorf("%w: duplicate request ID %q", ErrInvalidBackendResult, result.ID)
		}
		result.Output = append([]float64(nil), result.Output...)
		byID[result.ID] = result
	}
	if len(byID) != len(expected) {
		return nil, fmt.Errorf("%w: missing request result", ErrInvalidBackendResult)
	}
	return byID, nil
}

func (s *Scheduler) recordDeadlineMissLocked(e *queueEntry) {
	if e.deadlineRecorded {
		return
	}
	e.deadlineRecorded = true
	s.stats.DeadlineMisses++
}

func cloneRequest(request Request) Request {
	request.Input = append([]float64(nil), request.Input...)
	return request
}

func cloneResult(result Result) Result {
	result.Output = append([]float64(nil), result.Output...)
	return result
}

// ServiceShares returns tenants sorted by ID with their fraction of dispatched
// requests. It is a convenience for stable reporting by local tools.
func (stats Stats) ServiceShares() []ServiceShare {
	shares := make([]ServiceShare, 0, len(stats.TenantService))
	for tenant, count := range stats.TenantService {
		shares = append(shares, ServiceShare{Tenant: tenant, Requests: count})
	}
	sort.Slice(shares, func(i, j int) bool { return shares[i].Tenant < shares[j].Tenant })
	var total uint64
	for _, share := range shares {
		total += share.Requests
	}
	if total != 0 {
		for i := range shares {
			shares[i].Fraction = float64(shares[i].Requests) / float64(total)
		}
	}
	return shares
}

// ServiceShare reports a tenant's dispatched request count and fraction.
type ServiceShare struct {
	Tenant   string  `json:"tenant"`
	Requests uint64  `json:"requests"`
	Fraction float64 `json:"fraction"`
}
