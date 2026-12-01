package sampler

import (
	"encoding/json"
	"errors"
	"hash/fnv"
	"sort"
	"time"
)

type Span struct {
	TraceID    string            `json:"trace_id"`
	SpanID     string            `json:"span_id"`
	At         time.Time         `json:"at"`
	Duration   time.Duration     `json:"duration_ns"`
	Error      bool              `json:"error,omitempty"`
	Attributes map[string]string `json:"attributes,omitempty"`
	Bytes      int               `json:"bytes,omitempty"`
}
type Decision struct {
	TraceID string `json:"trace_id"`
	Outcome string `json:"outcome"`
	Reason  string `json:"reason"`
	Spans   int    `json:"spans"`
}
type Policy struct {
	KeepErrors  bool
	MinLatency  time.Duration
	Probability float64
	Seed        uint64
	Attributes  map[string]string
}
type Limits struct {
	MaxTraces, MaxSpans, MaxBytes int
	Residence                     time.Duration
}
type trace struct {
	spans       []Span
	bytes       int
	first, last time.Time
	err         bool
	latency     time.Duration
	attrs       map[string]string
}
type Engine struct {
	limits  Limits
	policy  Policy
	traces  map[string]*trace
	bytes   int
	decided []Decision
}

func New(l Limits, p Policy) (*Engine, error) {
	if l.MaxTraces < 1 || l.MaxSpans < 1 || l.MaxBytes < 1 || l.Residence <= 0 {
		return nil, errors.New("all limits must be positive")
	}
	if p.Probability < 0 || p.Probability > 1 {
		return nil, errors.New("probability must be between zero and one")
	}
	return &Engine{limits: l, policy: p, traces: map[string]*trace{}}, nil
}
func (e *Engine) Add(s Span) error {
	if s.TraceID == "" {
		return errors.New("trace_id is required")
	}
	if s.At.IsZero() {
		return errors.New("at is required")
	}
	e.Expire(s.At)
	n := s.Bytes
	if n <= 0 {
		b, _ := json.Marshal(s)
		n = len(b)
	}
	t := e.traces[s.TraceID]
	if t == nil {
		t = &trace{first: s.At, attrs: map[string]string{}}
		e.traces[s.TraceID] = t
	}
	if n > e.limits.MaxBytes || len(t.spans)+1 > e.limits.MaxSpans {
		e.finish(s.TraceID, "capacity_evicted", "trace_limit")
		return nil
	}
	t.spans = append(t.spans, s)
	t.bytes += n
	e.bytes += n
	t.last = s.At
	if s.Error {
		t.err = true
	}
	if s.Duration > t.latency {
		t.latency = s.Duration
	}
	for k, v := range s.Attributes {
		t.attrs[k] = v
	}
	for len(e.traces) > e.limits.MaxTraces || e.bytes > e.limits.MaxBytes {
		e.evictOldest()
	}
	return nil
}
func (e *Engine) Expire(now time.Time) {
	ids := make([]string, 0)
	for id, t := range e.traces {
		if now.Sub(t.first) >= e.limits.Residence {
			ids = append(ids, id)
		}
	}
	sort.Strings(ids)
	for _, id := range ids {
		e.finish(id, "incomplete", "residence_timeout")
	}
}
func (e *Engine) Decide(id string) Decision {
	if e.traces[id] == nil {
		return Decision{TraceID: id, Outcome: "incomplete", Reason: "unknown_trace"}
	}
	t := e.traces[id]
	reason := "probability"
	keep := false
	if e.policy.KeepErrors && t.err {
		keep = true
		reason = "error"
	} else if e.policy.MinLatency > 0 && t.latency >= e.policy.MinLatency {
		keep = true
		reason = "latency"
	} else {
		keys := make([]string, 0, len(e.policy.Attributes))
		for k := range e.policy.Attributes {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		for _, k := range keys {
			if t.attrs[k] == e.policy.Attributes[k] {
				keep = true
				reason = "attribute:" + k
				break
			}
		}
		if !keep && e.policy.Probability > 0 && sample(id, e.policy.Seed) < e.policy.Probability {
			keep = true
			reason = "probability"
		}
	}
	out := "dropped"
	if keep {
		out = "sampled"
	}
	return e.finish(id, out, reason)
}

// Finalize decides every buffered trace in trace-ID order. This is useful for
// finite replays where no later span will advance residence-time expiry.
func (e *Engine) Finalize() []Decision {
	ids := make([]string, 0, len(e.traces))
	for id := range e.traces {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	out := make([]Decision, 0, len(ids))
	for _, id := range ids {
		out = append(out, e.Decide(id))
	}
	return out
}
func sample(id string, seed uint64) float64 {
	h := fnv.New64a()
	_, _ = h.Write([]byte(id))
	var b [8]byte
	for i := range b {
		b[i] = byte(seed >> (8 * i))
	}
	_, _ = h.Write(b[:])
	return float64(h.Sum64()) / float64(^uint64(0))
}
func (e *Engine) finish(id, out, reason string) Decision {
	t := e.traces[id]
	d := Decision{TraceID: id, Outcome: out, Reason: reason}
	if t != nil {
		d.Spans = len(t.spans)
		e.bytes -= t.bytes
		delete(e.traces, id)
	}
	e.decided = append(e.decided, d)
	return d
}
func (e *Engine) evictOldest() {
	var id string
	var first time.Time
	for k, t := range e.traces {
		if id == "" || t.first.Before(first) || (t.first.Equal(first) && k < id) {
			id = k
			first = t.first
		}
	}
	if id != "" {
		e.finish(id, "capacity_evicted", "buffer_budget")
	}
}
func (e *Engine) Stats() (traces, bytes int) { return len(e.traces), e.bytes }
func (e *Engine) Decisions() []Decision      { return append([]Decision(nil), e.decided...) }
