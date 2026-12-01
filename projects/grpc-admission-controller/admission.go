// Package admission implements a deterministic, bounded RPC admission queue.
package admission

import (
	"errors"
	"fmt"
	"sort"
	"sync"
)

// MethodClass groups RPCs with comparable cost and service objectives.
type MethodClass string

const (
	MethodInteractive MethodClass = "interactive"
	MethodBatch       MethodClass = "batch"
	MethodControl     MethodClass = "control"
)

// Request is an RPC considered at its arrival time. Times and costs use
// caller-defined integer units (normally milliseconds and work units).
type Request struct {
	ID            string      `json:"id"`
	Method        MethodClass `json:"method_class"`
	Arrival       int64       `json:"arrival"`
	Deadline      int64       `json:"deadline"`
	EstimatedCost int64       `json:"estimated_cost"`
	Priority      int         `json:"priority"`
	Tenant        string      `json:"tenant_key"`
}

type DecisionKind string

const (
	Accept DecisionKind = "accept"
	Queue  DecisionKind = "queue"
	Reject DecisionKind = "reject"
)

type Reason string

const (
	ReasonImmediate      Reason = "immediate_capacity"
	ReasonQueued         Reason = "queued"
	ReasonQueueFull      Reason = "queue_full"
	ReasonExpired        Reason = "deadline_expired"
	ReasonInfeasible     Reason = "deadline_infeasible"
	ReasonInvalid        Reason = "invalid_request"
	ReasonNoTenantBudget Reason = "tenant_budget_exhausted"
)

type Decision struct {
	RequestID  string       `json:"request_id"`
	Kind       DecisionKind `json:"decision"`
	Reason     Reason       `json:"reason"`
	Start      int64        `json:"start"`
	Finish     int64        `json:"finish"`
	QueueDepth int          `json:"queue_depth"`
}

type Config struct {
	Capacity            int
	QueueCapacity       int
	TenantWeights       map[string]int
	DefaultTenantWeight int
}

type Stats struct {
	Accepted         int            `json:"accepted"`
	Queued           int            `json:"queued"`
	Rejected         int            `json:"rejected"`
	RejectedByReason map[Reason]int `json:"rejected_by_reason"`
	QueueHighWater   int            `json:"queue_high_water"`
}

type Policy interface {
	Admit(Request) Decision
	Complete(now int64) []Request
	Stats() Stats
	QueueLen() int
}

type scheduled struct {
	request       Request
	start, finish int64
}
type Core struct {
	mu        sync.Mutex
	cfg       Config
	busyUntil int64
	queue     []Request
	stats     Stats
	// tenant service is charged when work starts; virtual finish times ensure
	// weighted fair ordering among queued work without starving light tenants.
	virtual map[string]float64
}

func New(cfg Config) (*Core, error) {
	if cfg.Capacity < 1 || cfg.QueueCapacity < 0 {
		return nil, errors.New("capacity must be positive and queue capacity non-negative")
	}
	if cfg.DefaultTenantWeight <= 0 {
		cfg.DefaultTenantWeight = 1
	}
	weights := make(map[string]int, len(cfg.TenantWeights))
	for tenant, weight := range cfg.TenantWeights {
		if tenant == "" || weight < 1 {
			return nil, errors.New("tenant weights must have a key and be positive")
		}
		weights[tenant] = weight
	}
	cfg.TenantWeights = weights
	return &Core{cfg: cfg, stats: Stats{RejectedByReason: make(map[Reason]int)}, virtual: make(map[string]float64)}, nil
}

func (c *Core) weight(tenant string) int {
	if w := c.cfg.TenantWeights[tenant]; w > 0 {
		return w
	}
	return c.cfg.DefaultTenantWeight
}

// Admit validates, rejects impossible work, starts it when service capacity is
// available, or places it in the bounded queue after a conservative feasibility check.
func (c *Core) Admit(r Request) Decision {
	c.mu.Lock()
	defer c.mu.Unlock()
	decision := Decision{RequestID: r.ID, Kind: Reject, Reason: ReasonInvalid}
	if r.ID == "" || r.Tenant == "" || r.Method == "" || r.Arrival < 0 || r.Deadline < 0 || r.EstimatedCost < 1 {
		c.reject(ReasonInvalid)
		return decision
	}
	if r.Deadline <= r.Arrival {
		c.reject(ReasonExpired)
		decision.Reason = ReasonExpired
		return decision
	}
	start := max(r.Arrival, c.busyUntil)
	if start == r.Arrival && c.busyUntil <= r.Arrival {
		finish := safeAdd(start, r.EstimatedCost)
		if finish > r.Deadline {
			c.reject(ReasonInfeasible)
			decision.Reason = ReasonInfeasible
			return decision
		}
		c.busyUntil = finish
		c.stats.Accepted++
		decision.Kind = Accept
		decision.Reason = ReasonImmediate
		decision.Start = start
		decision.Finish = finish
		return decision
	}
	if c.cfg.QueueCapacity == 0 || len(c.queue) >= c.cfg.QueueCapacity {
		c.reject(ReasonQueueFull)
		decision.Reason = ReasonQueueFull
		return decision
	}
	// FIFO drain bound is intentionally conservative: it avoids accepting a
	// queued request whose deadline cannot survive all currently queued work.
	projected := max(r.Arrival, c.busyUntil)
	for _, queued := range c.queue {
		projected = safeAdd(projected, queued.EstimatedCost)
	}
	finish := safeAdd(projected, r.EstimatedCost)
	if finish > r.Deadline {
		c.reject(ReasonInfeasible)
		decision.Reason = ReasonInfeasible
		return decision
	}
	c.queue = append(c.queue, r)
	c.stats.Queued++
	if len(c.queue) > c.stats.QueueHighWater {
		c.stats.QueueHighWater = len(c.queue)
	}
	decision.Kind = Queue
	decision.Reason = ReasonQueued
	decision.QueueDepth = len(c.queue)
	return decision
}

func (c *Core) reject(reason Reason) { c.stats.Rejected++; c.stats.RejectedByReason[reason]++ }
func safeAdd(a, b int64) int64 {
	if b > 0 && a > int64(^uint64(0)>>1)-b {
		return int64(^uint64(0) >> 1)
	}
	return a + b
}

// Complete advances service to now and starts feasible queued work in weighted
// fair order. Lower priorities start first; equal priorities use weighted virtual
// service, then arrival and ID for deterministic ties. Returned requests started.
func (c *Core) Complete(now int64) []Request {
	c.mu.Lock()
	defer c.mu.Unlock()
	if now < c.busyUntil {
		return nil
	}
	c.busyUntil = now
	var started []Request
	for len(c.queue) > 0 {
		i := c.nextIndex()
		r := c.queue[i]
		finish := safeAdd(now, r.EstimatedCost)
		if finish > r.Deadline {
			c.queue = append(c.queue[:i], c.queue[i+1:]...)
			c.reject(ReasonInfeasible)
			continue
		}
		c.queue = append(c.queue[:i], c.queue[i+1:]...)
		c.busyUntil = finish
		started = append(started, r)
		c.stats.Accepted++
		c.virtual[r.Tenant] += float64(r.EstimatedCost) / float64(c.weight(r.Tenant))
		break // one service slot; caller completes again at its finish
	}
	return started
}
func (c *Core) nextIndex() int {
	best := 0
	for i := 1; i < len(c.queue); i++ {
		a, b := c.queue[i], c.queue[best]
		if a.Priority > b.Priority || (a.Priority == b.Priority && (c.virtual[a.Tenant] < c.virtual[b.Tenant] || (c.virtual[a.Tenant] == c.virtual[b.Tenant] && (a.Arrival < b.Arrival || (a.Arrival == b.Arrival && a.ID < b.ID))))) {
			best = i
		}
	}
	return best
}
func (c *Core) Stats() Stats {
	c.mu.Lock()
	defer c.mu.Unlock()
	out := c.stats
	out.RejectedByReason = make(map[Reason]int, len(c.stats.RejectedByReason))
	for k, v := range c.stats.RejectedByReason {
		out.RejectedByReason[k] = v
	}
	return out
}
func (c *Core) QueueLen() int { c.mu.Lock(); defer c.mu.Unlock(); return len(c.queue) }

// Snapshot returns queued requests in deterministic service order for inspection.
func (c *Core) Snapshot() []Request {
	c.mu.Lock()
	defer c.mu.Unlock()
	out := append([]Request(nil), c.queue...)
	sort.SliceStable(out, func(i, j int) bool {
		a, b := out[i], out[j]
		if a.Priority != b.Priority {
			return a.Priority > b.Priority
		}
		if c.virtual[a.Tenant] != c.virtual[b.Tenant] {
			return c.virtual[a.Tenant] < c.virtual[b.Tenant]
		}
		if a.Arrival != b.Arrival {
			return a.Arrival < b.Arrival
		}
		return a.ID < b.ID
	})
	return out
}

func (d Decision) String() string { return fmt.Sprintf("%s:%s", d.Kind, d.Reason) }
