// Package shedder provides deterministic, bounded admission control for RPC work.
package shedder

import (
	"errors"
	"math"
	"sort"
	"sync"
)

type Request struct {
	ID            string `json:"id"`
	Tenant        string `json:"tenant"`
	Method        string `json:"method"`
	Arrival       int64  `json:"arrival"`
	Deadline      int64  `json:"deadline"`
	EstimatedCost int64  `json:"estimated_cost"`
	Priority      int    `json:"priority"`
}

type Kind string

const (
	Admit  Kind = "admit"
	Defer  Kind = "defer"
	Reject Kind = "reject"
)

type Decision struct {
	RequestID  string `json:"request_id"`
	Tenant     string `json:"tenant"`
	Kind       Kind   `json:"decision"`
	Reason     string `json:"reason"`
	Slack      int64  `json:"deadline_slack"`
	Cost       int64  `json:"estimated_cost"`
	Priority   int    `json:"priority"`
	QueueDepth int    `json:"queue_depth"`
	Start      int64  `json:"estimated_start"`
	Finish     int64  `json:"estimated_finish"`
}

type Config struct {
	Capacity                int     `json:"capacity"`
	QueueCapacity           int     `json:"queue_capacity"`
	MaxTenants              int     `json:"max_tenants"`
	MaxOutstandingPerTenant int     `json:"max_outstanding_per_tenant"`
	MaxQueuedPerTenant      int     `json:"max_queued_per_tenant"`
	PressureThreshold       float64 `json:"pressure_threshold"`
	MinSlack                int64   `json:"min_slack"`
}

type tenantState struct{ Outstanding, Queued int }
type queued struct {
	req           Request
	start, finish int64
}
type Engine struct {
	mu        sync.Mutex
	cfg       Config
	busyUntil []int64
	queue     []queued
	tenants   map[string]tenantState
	decisions []Decision
}

func New(cfg Config) (*Engine, error) {
	if cfg.Capacity < 1 || cfg.QueueCapacity < 0 || cfg.MaxTenants < 1 || cfg.MaxOutstandingPerTenant < 1 || cfg.MaxQueuedPerTenant < 0 || cfg.PressureThreshold < 0 || cfg.PressureThreshold > 1 || cfg.MinSlack < 0 {
		return nil, errors.New("invalid admission configuration")
	}
	return &Engine{cfg: cfg, busyUntil: make([]int64, cfg.Capacity), tenants: make(map[string]tenantState)}, nil
}

func (e *Engine) Admit(r Request) Decision {
	e.mu.Lock()
	defer e.mu.Unlock()
	d := Decision{RequestID: r.ID, Tenant: r.Tenant, Kind: Reject, Reason: "invalid_request", Cost: r.EstimatedCost, Priority: r.Priority}
	if r.ID == "" || r.Tenant == "" || r.Method == "" || r.Arrival < 0 || r.Deadline <= r.Arrival || r.EstimatedCost < 1 {
		return e.record(d)
	}
	d.Slack = r.Deadline - r.Arrival
	if d.Slack < e.cfg.MinSlack {
		d.Reason = "insufficient_deadline_slack"
		return e.record(d)
	}
	state, known := e.tenants[r.Tenant]
	if !known && len(e.tenants) >= e.cfg.MaxTenants {
		d.Reason = "tenant_state_limit"
		return e.record(d)
	}
	if state.Outstanding >= e.cfg.MaxOutstandingPerTenant {
		d.Reason = "tenant_outstanding_limit"
		return e.record(d)
	}
	idx, start := e.slot(r.Arrival)
	finish := add(start, r.EstimatedCost)
	if finish > r.Deadline {
		d.Reason = "deadline_infeasible"
		d.Start = start
		d.Finish = finish
		return e.record(d)
	}
	pressure := float64(len(e.queue)) / float64(max(1, e.cfg.QueueCapacity))
	if e.cfg.QueueCapacity == 0 {
		pressure = 1
	}
	if idx < 0 || start > r.Arrival || pressure >= e.cfg.PressureThreshold && e.cfg.PressureThreshold > 0 {
		if len(e.queue) >= e.cfg.QueueCapacity || state.Queued >= e.cfg.MaxQueuedPerTenant {
			d.Reason = "queue_pressure"
			d.QueueDepth = len(e.queue)
			return e.record(d)
		}
		d.Kind = Defer
		d.Reason = "queued_under_pressure"
		d.QueueDepth = len(e.queue) + 1
		e.queue = append(e.queue, queued{req: r, start: start, finish: finish})
		state.Outstanding++
		state.Queued++
		e.tenants[r.Tenant] = state
		return e.record(d)
	}
	e.busyUntil[idx] = finish
	state.Outstanding++
	e.tenants[r.Tenant] = state
	d.Kind = Admit
	d.Reason = "capacity_available"
	d.Start = start
	d.Finish = finish
	return e.record(d)
}

// Complete frees all slots finished by now, then dispatches feasible queued work.
func (e *Engine) Complete(now int64) []Decision {
	e.mu.Lock()
	defer e.mu.Unlock()
	for i, t := range e.busyUntil {
		if t <= now {
			e.busyUntil[i] = now
		}
	}
	sort.SliceStable(e.queue, func(i, j int) bool {
		a, b := e.queue[i].req, e.queue[j].req
		if a.Priority != b.Priority {
			return a.Priority > b.Priority
		}
		if a.Arrival != b.Arrival {
			return a.Arrival < b.Arrival
		}
		return a.ID < b.ID
	})
	var dispatched []Decision
	for len(e.queue) > 0 {
		i, start := e.slot(now)
		if i < 0 {
			break
		}
		q := e.queue[0]
		e.queue = e.queue[1:]
		state := e.tenants[q.req.Tenant]
		state.Queued--
		e.tenants[q.req.Tenant] = state
		d := Decision{RequestID: q.req.ID, Tenant: q.req.Tenant, Kind: Admit, Reason: "queue_dispatch", Slack: q.req.Deadline - now, Cost: q.req.EstimatedCost, Priority: q.req.Priority, Start: start, Finish: add(start, q.req.EstimatedCost), QueueDepth: len(e.queue)}
		if d.Finish > q.req.Deadline {
			d.Kind = Reject
			d.Reason = "deadline_infeasible"
			state.Outstanding--
			e.tenants[q.req.Tenant] = state
		} else {
			e.busyUntil[i] = d.Finish
		}
		dispatched = append(dispatched, e.record(d))
	}
	return dispatched
}

func (e *Engine) slot(at int64) (int, int64) {
	idx := -1
	earliest := int64(math.MaxInt64)
	for i, t := range e.busyUntil {
		if t <= at {
			return i, at
		}
		if t < earliest {
			idx = i
			earliest = t
		}
	}
	return idx, earliest
}
func (e *Engine) record(d Decision) Decision { e.decisions = append(e.decisions, d); return d }
func (e *Engine) TenantCount() int           { e.mu.Lock(); defer e.mu.Unlock(); return len(e.tenants) }
func (e *Engine) QueueLen() int              { e.mu.Lock(); defer e.mu.Unlock(); return len(e.queue) }
func (e *Engine) Decisions() []Decision {
	e.mu.Lock()
	defer e.mu.Unlock()
	return append([]Decision(nil), e.decisions...)
}
func add(a, b int64) int64 {
	if b > 0 && a > math.MaxInt64-b {
		return math.MaxInt64
	}
	return a + b
}
