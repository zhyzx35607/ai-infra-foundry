// Package router selects inference providers using request capabilities, price,
// latency estimates, and observed endpoint health.
package router

import (
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"sort"
	"sync"
	"time"
)

type Modality string

const (
	Text  Modality = "text"
	Image Modality = "image"
	Audio Modality = "audio"
)

type Capabilities struct {
	ContextTokens   int        `json:"context_tokens"`
	MaxOutputTokens int        `json:"max_output_tokens"`
	Inputs          []Modality `json:"inputs"`
	Outputs         []Modality `json:"outputs"`
	Tools           bool       `json:"tools"`
	JSON            bool       `json:"json"`
}

type Provider struct {
	Name               string        `json:"name"`
	Capabilities       Capabilities  `json:"capabilities"`
	InputPricePerMTok  float64       `json:"input_price_per_mtok"`
	OutputPricePerMTok float64       `json:"output_price_per_mtok"`
	Latency            time.Duration `json:"latency_ms"`
}

func (p *Provider) UnmarshalJSON(data []byte) error {
	type wire Provider
	var v struct {
		wire
		LatencyMS int64 `json:"latency_ms"`
	}
	if err := json.Unmarshal(data, &v); err != nil {
		return err
	}
	*p = Provider(v.wire)
	p.Latency = time.Duration(v.LatencyMS) * time.Millisecond
	return nil
}
func (p Provider) MarshalJSON() ([]byte, error) {
	type wire Provider
	return json.Marshal(struct {
		wire
		LatencyMS int64 `json:"latency_ms"`
	}{wire(p), int64(p.Latency / time.Millisecond)})
}

type Request struct {
	ID              string        `json:"id"`
	InputTokens     int           `json:"input_tokens"`
	MaxOutputTokens int           `json:"max_output_tokens"`
	Input           []Modality    `json:"input"`
	Output          []Modality    `json:"output"`
	Tools           bool          `json:"tools"`
	JSON            bool          `json:"json"`
	MaxCost         float64       `json:"max_cost"`
	MaxLatency      time.Duration `json:"max_latency_ms"`
	Deadline        time.Duration `json:"deadline_ms"`
}

func (q *Request) UnmarshalJSON(data []byte) error {
	type wire Request
	var v struct {
		wire
		MaxLatencyMS int64 `json:"max_latency_ms"`
		DeadlineMS   int64 `json:"deadline_ms"`
	}
	if err := json.Unmarshal(data, &v); err != nil {
		return err
	}
	*q = Request(v.wire)
	q.MaxLatency = time.Duration(v.MaxLatencyMS) * time.Millisecond
	q.Deadline = time.Duration(v.DeadlineMS) * time.Millisecond
	return nil
}
func (q Request) MarshalJSON() ([]byte, error) {
	type wire Request
	return json.Marshal(struct {
		wire
		MaxLatencyMS int64 `json:"max_latency_ms"`
		DeadlineMS   int64 `json:"deadline_ms"`
	}{wire(q), int64(q.MaxLatency / time.Millisecond), int64(q.Deadline / time.Millisecond)})
}

type Policy struct {
	CostWeight       float64       `json:"cost_weight"`
	LatencyWeight    float64       `json:"latency_weight"`
	FailureThreshold int           `json:"failure_threshold"`
	BreakerCooldown  time.Duration `json:"breaker_cooldown_ms"`
	EWMAAlpha        float64       `json:"ewma_alpha"`
	MaxAttempts      int           `json:"max_attempts"`
}

func (p *Policy) UnmarshalJSON(data []byte) error {
	type wire Policy
	var v struct {
		wire
		CooldownMS int64 `json:"breaker_cooldown_ms"`
	}
	if err := json.Unmarshal(data, &v); err != nil {
		return err
	}
	*p = Policy(v.wire)
	p.BreakerCooldown = time.Duration(v.CooldownMS) * time.Millisecond
	return nil
}
func (p Policy) MarshalJSON() ([]byte, error) {
	type wire Policy
	return json.Marshal(struct {
		wire
		CooldownMS int64 `json:"breaker_cooldown_ms"`
	}{wire(p), int64(p.BreakerCooldown / time.Millisecond)})
}

type Outcome struct {
	At      time.Duration `json:"at_ms"`
	Latency time.Duration `json:"latency_ms"`
	Cost    float64       `json:"cost"`
	Success bool          `json:"success"`
}

type EndpointEvent struct {
	At       time.Duration `json:"at_ms"`
	Provider string        `json:"provider"`
	Success  bool          `json:"success"`
	Latency  time.Duration `json:"latency_ms"`
}

func (e *EndpointEvent) UnmarshalJSON(data []byte) error {
	type wire EndpointEvent
	var v struct {
		wire
		AtMS      int64 `json:"at_ms"`
		LatencyMS int64 `json:"latency_ms"`
	}
	if err := json.Unmarshal(data, &v); err != nil {
		return err
	}
	*e = EndpointEvent(v.wire)
	e.At = time.Duration(v.AtMS) * time.Millisecond
	e.Latency = time.Duration(v.LatencyMS) * time.Millisecond
	return nil
}
func (e EndpointEvent) MarshalJSON() ([]byte, error) {
	type wire EndpointEvent
	return json.Marshal(struct {
		wire
		AtMS      int64 `json:"at_ms"`
		LatencyMS int64 `json:"latency_ms"`
	}{wire(e), int64(e.At / time.Millisecond), int64(e.Latency / time.Millisecond)})
}

type Candidate struct {
	Provider string        `json:"provider"`
	Cost     float64       `json:"estimated_cost"`
	Latency  time.Duration `json:"estimated_latency_ms"`
	Score    float64       `json:"score"`
}

func (c Candidate) MarshalJSON() ([]byte, error) {
	return json.Marshal(struct {
		Provider  string  `json:"provider"`
		Cost      float64 `json:"estimated_cost"`
		LatencyMS int64   `json:"estimated_latency_ms"`
		Score     float64 `json:"score"`
	}{c.Provider, c.Cost, int64(c.Latency / time.Millisecond), c.Score})
}

type Attempt struct {
	Provider      string        `json:"provider"`
	Timeout       time.Duration `json:"timeout_ms"`
	FallbackCause string        `json:"fallback_cause,omitempty"`
}

func (a Attempt) MarshalJSON() ([]byte, error) {
	return json.Marshal(struct {
		Provider      string `json:"provider"`
		TimeoutMS     int64  `json:"timeout_ms"`
		FallbackCause string `json:"fallback_cause,omitempty"`
	}{a.Provider, int64(a.Timeout / time.Millisecond), a.FallbackCause})
}

type Decision struct {
	Selected   string            `json:"selected,omitempty"`
	Reason     string            `json:"reason"`
	Candidates []Candidate       `json:"candidates"`
	Attempts   []Attempt         `json:"attempts"`
	Rejected   map[string]string `json:"rejected,omitempty"`
}

type endpoint struct {
	provider   Provider
	latency    time.Duration
	failures   int
	openUntil  time.Duration
	last       time.Duration
	hasOutcome bool
}

type Router struct {
	mu        sync.RWMutex
	policy    Policy
	endpoints map[string]*endpoint
}

var ErrNoProvider = errors.New("no eligible healthy provider")

func New(providers []Provider, p Policy) (*Router, error) {
	if len(providers) == 0 {
		return nil, errors.New("at least one provider is required")
	}
	if p.CostWeight < 0 || p.LatencyWeight < 0 || p.CostWeight+p.LatencyWeight == 0 {
		return nil, errors.New("policy weights must be nonnegative and not both zero")
	}
	if p.FailureThreshold <= 0 {
		p.FailureThreshold = 3
	}
	if p.BreakerCooldown <= 0 {
		p.BreakerCooldown = 30 * time.Second
	}
	if p.EWMAAlpha <= 0 || p.EWMAAlpha > 1 {
		p.EWMAAlpha = .25
	}
	if p.MaxAttempts <= 0 {
		p.MaxAttempts = 3
	}
	r := &Router{policy: p, endpoints: make(map[string]*endpoint, len(providers))}
	for _, provider := range providers {
		if provider.Name == "" || provider.Latency <= 0 || provider.InputPricePerMTok < 0 || provider.OutputPricePerMTok < 0 {
			return nil, fmt.Errorf("invalid provider %q", provider.Name)
		}
		if _, ok := r.endpoints[provider.Name]; ok {
			return nil, fmt.Errorf("duplicate provider %q", provider.Name)
		}
		r.endpoints[provider.Name] = &endpoint{provider: provider, latency: provider.Latency}
	}
	return r, nil
}

func (r *Router) Observe(name string, o Outcome) error {
	r.mu.Lock()
	defer r.mu.Unlock()
	e, ok := r.endpoints[name]
	if !ok {
		return fmt.Errorf("unknown provider %q", name)
	}
	if o.Latency < 0 || o.Cost < 0 {
		return errors.New("outcome latency and cost must be nonnegative")
	}
	if e.hasOutcome && o.At < e.last {
		return fmt.Errorf("outcome for provider %q is older than its latest observation", name)
	}
	e.last = o.At
	e.hasOutcome = true
	if o.Latency > 0 {
		e.latency = time.Duration(float64(e.latency)*(1-r.policy.EWMAAlpha) + float64(o.Latency)*r.policy.EWMAAlpha)
	}
	if o.Success {
		e.failures = 0
	} else {
		e.failures++
		if e.failures >= r.policy.FailureThreshold {
			e.openUntil = o.At + r.policy.BreakerCooldown
		}
	}
	return nil
}

func (r *Router) ApplyEvent(event EndpointEvent) error {
	return r.Observe(event.Provider, Outcome{At: event.At, Latency: event.Latency, Success: event.Success})
}

func (r *Router) Plan(req Request, now time.Duration) Decision {
	r.mu.RLock()
	defer r.mu.RUnlock()
	d := Decision{Reason: "no eligible healthy provider", Rejected: map[string]string{}}
	if req.InputTokens < 0 || req.MaxOutputTokens < 0 || req.MaxCost < 0 || math.IsNaN(req.MaxCost) || math.IsInf(req.MaxCost, 0) || req.MaxLatency < 0 || req.Deadline < 0 || now < 0 {
		d.Reason = "invalid request constraints"
		return d
	}
	if req.InputTokens > math.MaxInt-req.MaxOutputTokens {
		d.Reason = "invalid request constraints"
		return d
	}
	remaining := req.Deadline
	if req.Deadline == 0 {
		remaining = req.MaxLatency
	}
	if req.MaxLatency > 0 && (remaining == 0 || req.MaxLatency < remaining) {
		remaining = req.MaxLatency
	}
	if remaining <= 0 {
		d.Reason = "request has no time budget"
		return d
	}
	for name, e := range r.endpoints {
		why := eligible(e.provider, req)
		if why == "" && e.openUntil > now {
			why = fmt.Sprintf("circuit open until %dms", e.openUntil/time.Millisecond)
		}
		if why != "" {
			d.Rejected[name] = why
			continue
		}
		cost := (float64(req.InputTokens)*e.provider.InputPricePerMTok + float64(req.MaxOutputTokens)*e.provider.OutputPricePerMTok) / 1_000_000
		if req.MaxCost > 0 && cost > req.MaxCost {
			d.Rejected[name] = "estimated cost exceeds request limit"
			continue
		}
		lat := e.latency
		if req.MaxLatency > 0 && lat > req.MaxLatency {
			d.Rejected[name] = "estimated latency exceeds request limit"
			continue
		}
		d.Candidates = append(d.Candidates, Candidate{Provider: name, Cost: cost, Latency: lat})
	}
	if len(d.Candidates) == 0 {
		return d
	}
	maxCost, maxLatency := 0.0, time.Duration(0)
	for _, c := range d.Candidates {
		if c.Cost > maxCost {
			maxCost = c.Cost
		}
		if c.Latency > maxLatency {
			maxLatency = c.Latency
		}
	}
	for i := range d.Candidates {
		c := &d.Candidates[i]
		costNorm := 0.0
		if maxCost > 0 {
			costNorm = c.Cost / maxCost
		}
		latNorm := float64(c.Latency) / float64(maxLatency)
		c.Score = (r.policy.CostWeight*costNorm + r.policy.LatencyWeight*latNorm) / (r.policy.CostWeight + r.policy.LatencyWeight)
	}
	sort.Slice(d.Candidates, func(i, j int) bool {
		a, b := d.Candidates[i], d.Candidates[j]
		if a.Score == b.Score {
			return a.Provider < b.Provider
		}
		return a.Score < b.Score
	})
	d.Selected = d.Candidates[0].Provider
	d.Reason = "lowest normalized cost/latency score"
	// Reserve predicted time for remaining attempts; each attempt receives only
	// its fair share of the remaining request budget, never more than remaining.
	left := remaining
	cause := ""
	planCount := len(d.Candidates)
	if planCount > r.policy.MaxAttempts {
		planCount = r.policy.MaxAttempts
	}
	for i, c := range d.Candidates {
		if i >= planCount {
			break
		}
		attemptsLeft := planCount - i
		timeout := left / time.Duration(attemptsLeft)
		if timeout <= 0 {
			break
		}
		if c.Latency < timeout {
			timeout = c.Latency
		}
		d.Attempts = append(d.Attempts, Attempt{Provider: c.Provider, Timeout: timeout, FallbackCause: cause})
		left -= timeout
		cause = "previous attempt failed"
		if left <= 0 {
			break
		}
	}
	return d
}

func (r *Router) Select(req Request, now time.Duration) (Decision, error) {
	d := r.Plan(req, now)
	if d.Selected == "" {
		return d, ErrNoProvider
	}
	return d, nil
}

func eligible(p Provider, q Request) string {
	if q.InputTokens+q.MaxOutputTokens > p.Capabilities.ContextTokens {
		return "context limit exceeded"
	}
	if p.Capabilities.MaxOutputTokens > 0 && q.MaxOutputTokens > p.Capabilities.MaxOutputTokens {
		return "output token limit exceeded"
	}
	for _, m := range q.Input {
		if !validModality(m) {
			return "unsupported input modality: " + string(m)
		}
		if !contains(p.Capabilities.Inputs, m) {
			return "input modality unsupported: " + string(m)
		}
	}
	for _, m := range q.Output {
		if !validModality(m) {
			return "unsupported output modality: " + string(m)
		}
		if !contains(p.Capabilities.Outputs, m) {
			return "output modality unsupported: " + string(m)
		}
	}
	if q.Tools && !p.Capabilities.Tools {
		return "tool calling unsupported"
	}
	if q.JSON && !p.Capabilities.JSON {
		return "structured JSON output unsupported"
	}
	return ""
}
func validModality(m Modality) bool {
	return m == Text || m == Image || m == Audio
}
func contains(xs []Modality, x Modality) bool {
	for _, v := range xs {
		if v == x {
			return true
		}
	}
	return false
}

// EstimatedCost exposes the same token-priced estimate used by selection.
func EstimatedCost(p Provider, q Request) float64 {
	return math.Max(0, (float64(q.InputTokens)*p.InputPricePerMTok+float64(q.MaxOutputTokens)*p.OutputPricePerMTok)/1_000_000)
}
