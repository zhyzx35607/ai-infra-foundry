package admission

import (
	"encoding/json"
	"fmt"
	"math/rand"
)

type TraceConfig struct {
	Seed          int64    `json:"seed"`
	Requests      int      `json:"requests"`
	Tenants       []string `json:"tenants"`
	ArrivalStep   int64    `json:"arrival_step"`
	DeadlineSlack int64    `json:"deadline_slack"`
	CostMin       int64    `json:"cost_min"`
	CostMax       int64    `json:"cost_max"`
}
type TenantResult struct {
	Accepted int     `json:"accepted"`
	Rejected int     `json:"rejected"`
	Share    float64 `json:"accepted_share"`
}
type SimulationResult struct {
	Policy         string                  `json:"policy"`
	Seed           int64                   `json:"seed"`
	Requests       int                     `json:"requests"`
	MeanLatency    float64                 `json:"mean_latency"`
	DeadlineMisses int                     `json:"deadline_misses"`
	RejectionRate  float64                 `json:"rejection_rate"`
	TenantShare    map[string]TenantResult `json:"tenant_share"`
	Stats          Stats                   `json:"stats"`
}

// GenerateTrace is stable across Go versions because it uses a fixed PRNG and
// consumes random values in a documented, fixed order.
func GenerateTrace(cfg TraceConfig) ([]Request, error) {
	if cfg.Requests < 1 || len(cfg.Tenants) < 1 || cfg.ArrivalStep < 0 || cfg.DeadlineSlack < 1 || cfg.CostMin < 1 || cfg.CostMax < cfg.CostMin {
		return nil, fmt.Errorf("invalid trace configuration")
	}
	rng := rand.New(rand.NewSource(cfg.Seed))
	methods := []MethodClass{MethodInteractive, MethodBatch, MethodControl}
	out := make([]Request, cfg.Requests)
	for i := range out {
		arrival := int64(i) * cfg.ArrivalStep
		tenant := cfg.Tenants[rng.Intn(len(cfg.Tenants))]
		cost := cfg.CostMin + rng.Int63n(cfg.CostMax-cfg.CostMin+1)
		method := methods[rng.Intn(len(methods))]
		priority := rng.Intn(3)
		slack := cfg.DeadlineSlack
		if method == MethodInteractive {
			slack = max(int64(1), slack/2)
		}
		out[i] = Request{ID: fmt.Sprintf("req-%05d", i), Method: method, Arrival: arrival, Deadline: arrival + slack, EstimatedCost: cost, Priority: priority, Tenant: tenant}
	}
	return out, nil
}

// Simulate replays arrivals and service completions in event time. The baseline
// policy uses equal weights; weighted enables caller-specified tenant shares.
func Simulate(name string, cfg Config, trace []Request) (SimulationResult, error) {
	core, err := New(cfg)
	if err != nil {
		return SimulationResult{}, err
	}
	result := SimulationResult{Policy: name, Seed: 0, Requests: len(trace), TenantShare: make(map[string]TenantResult)}
	tenants := make(map[string]bool)
	var latencyTotal int64
	completed := make(map[string]bool)
	var running *Request
	var finish int64
	for _, r := range trace {
		tenants[r.Tenant] = true
		if running != nil && finish <= r.Arrival {
			done := core.Complete(finish)
			if len(done) > 0 {
				rr := done[0]
				running = &rr
				finish = safeAdd(finish, rr.EstimatedCost)
			} else {
				running = nil
			}
		}
		if running == nil && core.QueueLen() > 0 {
			done := core.Complete(r.Arrival)
			if len(done) > 0 {
				rr := done[0]
				running = &rr
				finish = safeAdd(r.Arrival, rr.EstimatedCost)
			}
		}
		d := core.Admit(r)
		if d.Kind == Reject {
			tr := result.TenantShare[r.Tenant]
			tr.Rejected++
			result.TenantShare[r.Tenant] = tr
		}
		if d.Kind == Accept {
			tr := result.TenantShare[r.Tenant]
			tr.Accepted++
			result.TenantShare[r.Tenant] = tr
			latencyTotal += d.Start - r.Arrival
			completed[r.ID] = true
			if d.Finish > r.Deadline {
				result.DeadlineMisses++
			}
		}
	}
	// Drain admitted queue and count completion latency/misses. The active request
	// was already accounted at admission, and simulator latency measures wait time.
	for core.QueueLen() > 0 {
		now := finish
		if running == nil {
			now = 0
		}
		done := core.Complete(now)
		if len(done) == 0 {
			if core.QueueLen() > 0 {
				continue
			}
			break
		}
		rr := done[0]
		start := now
		latencyTotal += start - rr.Arrival
		if safeAdd(start, rr.EstimatedCost) > rr.Deadline {
			result.DeadlineMisses++
		}
		tr := result.TenantShare[rr.Tenant]
		tr.Accepted++
		result.TenantShare[rr.Tenant] = tr
		finish = safeAdd(start, rr.EstimatedCost)
		running = &rr
	}
	result.Stats = core.Stats()
	if result.Requests > 0 {
		result.RejectionRate = float64(result.Stats.Rejected) / float64(result.Requests)
		result.MeanLatency = float64(latencyTotal) / float64(result.Stats.Accepted)
	}
	for tenant := range tenants {
		tr := result.TenantShare[tenant]
		if result.Stats.Accepted > 0 {
			tr.Share = float64(tr.Accepted) / float64(result.Stats.Accepted)
		}
		result.TenantShare[tenant] = tr
	}
	return result, nil
}
func EncodeResults(results []SimulationResult) ([]byte, error) {
	return json.MarshalIndent(results, "", "  ")
}
