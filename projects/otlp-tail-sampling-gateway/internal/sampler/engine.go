// Package sampler assembles bounded traces and makes deterministic tail decisions.
package sampler

import (
	"container/heap"
	"container/list"
	"hash/fnv"
	"strings"
	"sync"
	"time"

	"otlp-tail-sampling-gateway/internal/otlp"
)

const probabilityScale uint64 = 1_000_000

// Config bounds in-memory assembly. A trace's deadline is fixed when its first
// span is accepted, so traffic cannot keep a trace resident indefinitely.
type Config struct {
	DecisionWait      time.Duration
	MaxResidentTraces int
	MaxResidentBytes  int64
	ProbabilityPPM    uint32
	DurationThreshold time.Duration
	LateSpanTTL       time.Duration
	MaxLateTraces     int
}

// Decision describes a completed trace. Request contains only spans belonging
// to this trace and retains their original resource and scope groups.
type Decision struct {
	TraceID string
	Sampled bool
	Reason  string
	Request otlp.Request
}

// IngestResult reports spans rejected from this request. Rejections are also
// counted by reason in Stats and are returned through OTLP partialSuccess.
type IngestResult struct {
	RejectedSpans int
	Message       string
}

// Stats is a race-safe snapshot of residency and sampling/drop counters.
type Stats struct {
	ResidentTraces     int
	PeakResidentTraces int
	ResidentBytes      int64
	PeakResidentBytes  int64
	// RejectedSpans and the reason-specific drop fields count spans, including
	// every span shed for a trace that could not enter the resident set.
	AcceptedSpans      uint64
	SampledTraces      uint64
	UnsampledTraces    uint64
	RejectedSpans      uint64
	LateSpanDrops      uint64
	OverloadTraceDrops uint64
	OverloadByteDrops  uint64
	DuplicateSpanDrops uint64
	ErrorSampled       uint64
	DurationSampled    uint64
	ProbabilitySampled uint64
}

type traceState struct {
	id       string
	deadline time.Time
	sequence uint64
	spans    []otlp.Span
	spanIDs  map[string]struct{}
	bytes    int64
}

type deadlineEntry struct {
	id       string
	deadline time.Time
	sequence uint64
}
type deadlineHeap []deadlineEntry

func (h deadlineHeap) Len() int { return len(h) }
func (h deadlineHeap) Less(i, j int) bool {
	if h[i].deadline.Equal(h[j].deadline) {
		return h[i].sequence < h[j].sequence
	}
	return h[i].deadline.Before(h[j].deadline)
}
func (h deadlineHeap) Swap(i, j int) { h[i], h[j] = h[j], h[i] }
func (h *deadlineHeap) Push(x any)   { *h = append(*h, x.(deadlineEntry)) }
func (h *deadlineHeap) Pop() any {
	old := *h
	n := len(old)
	x := old[n-1]
	old[n-1] = deadlineEntry{}
	*h = old[:n-1]
	return x
}

type closedTrace struct {
	id      string
	expires time.Time
}

// Engine is safe for concurrent ingestion and deadline advancement.
type Engine struct {
	mu        sync.Mutex
	cfg       Config
	resident  map[string]*traceState
	deadlines deadlineHeap
	closed    map[string]*list.Element
	closedLRU *list.List
	nextSeq   uint64
	stats     Stats
}

// New creates an engine. Nonpositive capacity values receive conservative
// defaults; probability is clamped to the valid [0, 1] range.
func New(cfg Config) *Engine {
	if cfg.DecisionWait <= 0 {
		cfg.DecisionWait = 5 * time.Second
	}
	if cfg.MaxResidentTraces <= 0 {
		cfg.MaxResidentTraces = 1024
	}
	if cfg.MaxResidentBytes <= 0 {
		cfg.MaxResidentBytes = 64 << 20
	}
	if cfg.ProbabilityPPM > uint32(probabilityScale) {
		cfg.ProbabilityPPM = uint32(probabilityScale)
	}
	if cfg.DurationThreshold < 0 {
		cfg.DurationThreshold = 0
	}
	if cfg.LateSpanTTL <= 0 {
		cfg.LateSpanTTL = 2 * cfg.DecisionWait
	}
	if cfg.MaxLateTraces <= 0 {
		maxInt := int(^uint(0) >> 1)
		if cfg.MaxResidentTraces > maxInt/4 {
			cfg.MaxLateTraces = maxInt
		} else {
			cfg.MaxLateTraces = cfg.MaxResidentTraces * 4
		}
	}
	e := &Engine{
		cfg:       cfg,
		resident:  make(map[string]*traceState),
		deadlines: make(deadlineHeap, 0),
		closed:    make(map[string]*list.Element),
		closedLRU: list.New(),
	}
	heap.Init(&e.deadlines)
	return e
}

// Ingest adds accepted spans and closes any traces whose fixed deadline has
// elapsed. Each new trace is admitted atomically with respect to trace count,
// while spans for a resident trace are shed individually at the byte limit.
func (e *Engine) Ingest(req otlp.Request, now time.Time) (decisions []Decision, result IngestResult) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.advanceLocked(now, &decisions)
	e.pruneClosedLocked(now)

	reasons := make(map[string]struct{})
	for _, resource := range req.ResourceSpans {
		for _, scope := range resource.ScopeSpans {
			for _, span := range scope.Spans {
				traceID := strings.ToLower(span.TraceID)
				if _, done := e.closed[traceID]; done {
					e.rejectLocked(&result)
					e.stats.LateSpanDrops++
					reasons["late spans arrived after the trace decision"] = struct{}{}
					continue
				}
				state := e.resident[traceID]
				if state == nil && len(e.resident) >= e.cfg.MaxResidentTraces {
					e.rejectLocked(&result)
					e.stats.OverloadTraceDrops++
					reasons["resident trace capacity exceeded"] = struct{}{}
					continue
				}
				spanID := strings.ToLower(span.SpanID)
				if state != nil {
					if _, duplicate := state.spanIDs[spanID]; duplicate {
						e.rejectLocked(&result)
						e.stats.DuplicateSpanDrops++
						reasons["duplicate span identifiers were dropped"] = struct{}{}
						continue
					}
				}
				size := spanResidentBytes(span)
				if size > e.cfg.MaxResidentBytes-e.stats.ResidentBytes {
					e.rejectLocked(&result)
					e.stats.OverloadByteDrops++
					reasons["resident byte capacity exceeded"] = struct{}{}
					continue
				}
				if state == nil {
					e.nextSeq++
					state = &traceState{
						id:       traceID,
						deadline: now.Add(e.cfg.DecisionWait),
						sequence: e.nextSeq,
						spanIDs:  make(map[string]struct{}),
					}
					e.resident[traceID] = state
					heap.Push(&e.deadlines, deadlineEntry{id: traceID, deadline: state.deadline, sequence: state.sequence})
				}
				state.spans = append(state.spans, span)
				state.spanIDs[spanID] = struct{}{}
				state.bytes += size
				e.stats.ResidentBytes += size
				e.stats.AcceptedSpans++
				if len(e.resident) > e.stats.PeakResidentTraces {
					e.stats.PeakResidentTraces = len(e.resident)
				}
				if e.stats.ResidentBytes > e.stats.PeakResidentBytes {
					e.stats.PeakResidentBytes = e.stats.ResidentBytes
				}
			}
		}
	}
	e.stats.ResidentTraces = len(e.resident)
	if result.RejectedSpans > 0 {
		messages := make([]string, 0, len(reasons))
		for _, msg := range []string{
			"resident trace capacity exceeded",
			"resident byte capacity exceeded",
			"late spans arrived after the trace decision",
			"duplicate span identifiers were dropped",
		} {
			if _, ok := reasons[msg]; ok {
				messages = append(messages, msg)
			}
		}
		result.Message = strings.Join(messages, "; ")
	}
	return decisions, result
}

// Advance applies all deadlines at or before now in deadline/arrival order.
func (e *Engine) Advance(now time.Time) []Decision {
	e.mu.Lock()
	defer e.mu.Unlock()
	var decisions []Decision
	e.pruneClosedLocked(now)
	e.advanceLocked(now, &decisions)
	e.stats.ResidentTraces = len(e.resident)
	return decisions
}

// Stats returns a consistent snapshot, including current bounded residency.
func (e *Engine) Stats() Stats {
	e.mu.Lock()
	defer e.mu.Unlock()
	s := e.stats
	s.ResidentTraces = len(e.resident)
	return s
}

func (e *Engine) advanceLocked(now time.Time, out *[]Decision) {
	for e.deadlines.Len() > 0 && !e.deadlines[0].deadline.After(now) {
		entry := heap.Pop(&e.deadlines).(deadlineEntry)
		state := e.resident[entry.id]
		if state == nil || state.sequence != entry.sequence {
			continue
		}
		delete(e.resident, entry.id)
		e.stats.ResidentBytes -= state.bytes
		if e.stats.ResidentBytes < 0 {
			e.stats.ResidentBytes = 0
		}
		e.rememberClosedLocked(state.id, now)
		sampled, reason := e.decide(state)
		if sampled {
			e.stats.SampledTraces++
			switch reason {
			case "error":
				e.stats.ErrorSampled++
			case "duration":
				e.stats.DurationSampled++
			case "probability":
				e.stats.ProbabilitySampled++
			}
		} else {
			e.stats.UnsampledTraces++
		}
		*out = append(*out, Decision{
			TraceID: state.id,
			Sampled: sampled,
			Reason:  reason,
			Request: otlp.RequestFromSpans(state.spans),
		})
	}
}

func (e *Engine) decide(state *traceState) (bool, string) {
	var minStart, maxEnd uint64
	first := true
	for _, span := range state.spans {
		if span.StatusCode == 2 || span.ErrorType != "" || span.HTTPStatusCode >= 500 {
			return true, "error"
		}
		if first || span.StartTimeUnixNano < minStart {
			minStart = span.StartTimeUnixNano
		}
		if first || span.EndTimeUnixNano > maxEnd {
			maxEnd = span.EndTimeUnixNano
		}
		first = false
	}
	if e.cfg.DurationThreshold > 0 && maxEnd >= minStart && maxEnd-minStart >= uint64(e.cfg.DurationThreshold) {
		return true, "duration"
	}
	if e.cfg.ProbabilityPPM > 0 && probabilityValue(state.id) < uint64(e.cfg.ProbabilityPPM) {
		return true, "probability"
	}
	return false, "none"
}

func probabilityValue(id string) uint64 {
	h := fnv.New64a()
	_, _ = h.Write([]byte(strings.ToLower(id)))
	return h.Sum64() % probabilityScale
}

func spanResidentBytes(span otlp.Span) int64 {
	// Count retained wire fields and use a conservative fixed allowance for the
	// decoded Span, ID strings, map entries, and trace assembly bookkeeping.
	return int64(len(span.Raw) + len(span.Resource) + len(span.Scope) + len(span.ResourceSchemaURL) + len(span.ScopeSchemaURL) + len(span.TraceID) + len(span.SpanID) + len(span.ParentSpanID) + len(span.Name) + len(span.ErrorType) + span.GroupMetadataBytes + 384)
}

func (e *Engine) rejectLocked(result *IngestResult) {
	result.RejectedSpans++
	e.stats.RejectedSpans++
}

func (e *Engine) rememberClosedLocked(id string, now time.Time) {
	if old := e.closed[id]; old != nil {
		e.closedLRU.Remove(old)
		delete(e.closed, id)
	}
	entry := e.closedLRU.PushBack(closedTrace{id: id, expires: now.Add(e.cfg.LateSpanTTL)})
	e.closed[id] = entry
	for len(e.closed) > e.cfg.MaxLateTraces {
		front := e.closedLRU.Front()
		closed := front.Value.(closedTrace)
		delete(e.closed, closed.id)
		e.closedLRU.Remove(front)
	}
}

func (e *Engine) pruneClosedLocked(now time.Time) {
	for front := e.closedLRU.Front(); front != nil; front = e.closedLRU.Front() {
		closed := front.Value.(closedTrace)
		if closed.expires.After(now) {
			return
		}
		delete(e.closed, closed.id)
		e.closedLRU.Remove(front)
	}
}
