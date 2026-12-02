// Package admission makes deterministic, explainable decisions for a bounded inference queue.
package admission

import (
	"errors"
	"fmt"
	"sort"
	"sync"
)

var ErrInvalid = errors.New("invalid admission configuration or request")
var ErrNotFound = errors.New("reservation not found")

type Request struct {
	ID               string `json:"id"`
	Tenant           string `json:"tenant"`
	At               int64  `json:"at"`
	Deadline         int64  `json:"deadline"`
	PromptTokens     int64  `json:"prompt_tokens"`
	GenerationTokens int64  `json:"generation_tokens"`
	ServiceSeconds   int64  `json:"service_seconds"`
	Priority         bool   `json:"priority,omitempty"`
}

func (r Request) Cost() int64 { return r.PromptTokens + r.GenerationTokens }

type TenantLimit struct {
	Budget   int64 `json:"budget"`
	Reserved int64 `json:"reserved,omitempty"`
}
type Config struct {
	QueueCapacity    int                    `json:"queue_capacity"`
	ReservedCapacity int                    `json:"reserved_capacity,omitempty"`
	Capacity         int                    `json:"capacity"`
	Tenants          map[string]TenantLimit `json:"tenants"`
}
type Decision struct {
	ID          string `json:"id"`
	Tenant      string `json:"tenant"`
	At          int64  `json:"at"`
	Status      string `json:"status"`
	Reason      string `json:"reason"`
	Cost        int64  `json:"cost"`
	Start       int64  `json:"start,omitempty"`
	Finish      int64  `json:"finish,omitempty"`
	Reservation string `json:"reservation,omitempty"`
}
type Reservation struct {
	ID        string `json:"id"`
	Tenant    string `json:"tenant"`
	Cost      int64  `json:"cost"`
	ExpiresAt int64  `json:"expires_at"`
}
type Snapshot struct {
	Queue          int              `json:"queue"`
	QueuePeak      int              `json:"queue_peak"`
	InFlight       int              `json:"in_flight"`
	UsedByTenant   map[string]int64 `json:"used_by_tenant"`
	BudgetByTenant map[string]int64 `json:"budget_by_tenant"`
}
type Engine struct {
	mu          sync.Mutex
	cfg         Config
	active      map[string]Reservation
	used        map[string]int64
	queue, peak int
}

func New(cfg Config) (*Engine, error) {
	if cfg.QueueCapacity < 0 || cfg.Capacity <= 0 || cfg.ReservedCapacity < 0 || cfg.ReservedCapacity > cfg.Capacity || len(cfg.Tenants) == 0 {
		return nil, ErrInvalid
	}
	tenants := make(map[string]TenantLimit, len(cfg.Tenants))
	for name, l := range cfg.Tenants {
		if name == "" || l.Budget < 0 || l.Reserved < 0 || l.Reserved > l.Budget {
			return nil, ErrInvalid
		}
		tenants[name] = l
	}
	cfg.Tenants = tenants
	return &Engine{cfg: cfg, active: map[string]Reservation{}, used: map[string]int64{}}, nil
}
func (e *Engine) expire(now int64) {
	for id, r := range e.active {
		if r.ExpiresAt <= now {
			e.used[r.Tenant] -= r.Cost
			delete(e.active, id)
		}
	}
}

// Reserve atomically charges predicted prompt plus maximum generation tokens until release or expiry.
func (e *Engine) Reserve(id, tenant string, cost, now, expiresAt int64) (Reservation, error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.expire(now)
	limit, ok := e.cfg.Tenants[tenant]
	if id == "" || !ok || cost <= 0 || expiresAt <= now {
		return Reservation{}, ErrInvalid
	}
	if _, ok := e.active[id]; ok {
		return Reservation{}, fmt.Errorf("duplicate reservation %q", id)
	}
	if cost > limit.Budget-e.used[tenant] {
		return Reservation{}, fmt.Errorf("tenant budget exceeded")
	}
	r := Reservation{ID: id, Tenant: tenant, Cost: cost, ExpiresAt: expiresAt}
	e.active[id] = r
	e.used[tenant] += cost
	return r, nil
}
func (e *Engine) Release(id string) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	r, ok := e.active[id]
	if !ok {
		return ErrNotFound
	}
	e.used[r.Tenant] -= r.Cost
	delete(e.active, id)
	return nil
}
func (e *Engine) Snapshot() Snapshot { e.mu.Lock(); defer e.mu.Unlock(); return e.snapshot() }
func (e *Engine) snapshot() Snapshot {
	u := map[string]int64{}
	b := map[string]int64{}
	for t, l := range e.cfg.Tenants {
		u[t] = e.used[t]
		b[t] = l.Budget
	}
	return Snapshot{Queue: e.queue, QueuePeak: e.peak, InFlight: len(e.active), UsedByTenant: u, BudgetByTenant: b}
}

// Replay reserves the full predicted cost at arrival and releases it at completion. A stable
// earliest-finish scheduler models serving slots and a bounded FIFO wait queue.
func (e *Engine) Replay(requests []Request) ([]Decision, Snapshot, error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	type indexed struct {
		r Request
		i int
	}
	ordered := make([]indexed, len(requests))
	seen := map[string]bool{}
	lastAt := int64(0)
	for i, r := range requests {
		if r.ID == "" || seen[r.ID] || r.At < 0 || r.Deadline < 0 || r.PromptTokens < 0 || r.GenerationTokens < 0 || r.Cost() <= 0 || r.ServiceSeconds <= 0 {
			return nil, Snapshot{}, fmt.Errorf("%w at request %d", ErrInvalid, i)
		}
		if _, ok := e.cfg.Tenants[r.Tenant]; !ok {
			return nil, Snapshot{}, fmt.Errorf("%w: unknown tenant %q", ErrInvalid, r.Tenant)
		}
		seen[r.ID] = true
		ordered[i] = indexed{r, i}
		if r.At > lastAt {
			lastAt = r.At
		}
	}
	sort.SliceStable(ordered, func(i, j int) bool {
		if ordered[i].r.At == ordered[j].r.At {
			return ordered[i].i < ordered[j].i
		}
		return ordered[i].r.At < ordered[j].r.At
	})
	type job struct {
		start, finish int64
		tenant, id    string
		cost          int64
	}
	running := []job{}
	decisions := make([]Decision, 0, len(requests))
	queued := 0
	peak := 0
	used := map[string]int64{}
	for _, it := range ordered {
		r := it.r
		active := running[:0]
		for _, j := range running {
			if j.finish <= r.At {
				used[j.tenant] -= j.cost
			} else {
				active = append(active, j)
			}
		}
		running = active
		limit := e.cfg.Tenants[r.Tenant]
		start := r.At
		limitSlots := e.cfg.Capacity
		if !r.Priority {
			limitSlots -= e.cfg.ReservedCapacity
		}
		if limitSlots < 1 {
			limitSlots = 1
		}
		if len(running) >= limitSlots {
			start = running[0].finish
			for _, j := range running[1:] {
				if j.finish < start {
					start = j.finish
				}
			}
		}
		isQueued := start > r.At
		if isQueued {
			queued++
			if queued > peak {
				peak = queued
			}
			if queued > e.cfg.QueueCapacity {
				queued--
				decisions = append(decisions, Decision{ID: r.ID, Tenant: r.Tenant, At: r.At, Status: "reject", Reason: "queue_full", Cost: r.Cost()})
				continue
			}
		}
		finish := start + r.ServiceSeconds
		if r.Deadline > 0 && finish > r.Deadline {
			if isQueued {
				queued--
			}
			decisions = append(decisions, Decision{ID: r.ID, Tenant: r.Tenant, At: r.At, Status: "defer", Reason: "deadline", Cost: r.Cost(), Start: start, Finish: finish})
			continue
		}
		if r.Cost() > limit.Budget-used[r.Tenant] {
			if isQueued {
				queued--
			}
			decisions = append(decisions, Decision{ID: r.ID, Tenant: r.Tenant, At: r.At, Status: "reject", Reason: "tenant_budget", Cost: r.Cost()})
			continue
		}
		used[r.Tenant] += r.Cost()
		running = append(running, job{start, finish, r.Tenant, r.ID, r.Cost()})
		if isQueued {
			queued--
		}
		reason := "capacity_available"
		if isQueued {
			reason = "queued_for_capacity"
		} else if len(running) > e.cfg.Capacity-e.cfg.ReservedCapacity {
			reason = "reserved_capacity_borrowed"
		}
		decisions = append(decisions, Decision{ID: r.ID, Tenant: r.Tenant, At: r.At, Status: "accept", Reason: reason, Cost: r.Cost(), Start: start, Finish: finish, Reservation: r.ID})
	}
	// Replay reports utilization at the last arrival, retaining reservations whose work is still active.
	for _, j := range running {
		if j.finish > 0 && j.finish <= lastAt {
			used[j.tenant] -= j.cost
		}
	}
	e.used = used
	e.queue = queued
	e.peak = peak
	e.active = map[string]Reservation{}
	for _, j := range running {
		if j.finish > lastAt {
			e.active[j.id] = Reservation{ID: j.id, Tenant: j.tenant, Cost: j.cost, ExpiresAt: j.finish}
		}
	}
	return decisions, e.snapshot(), nil
}
