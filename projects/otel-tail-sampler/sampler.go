package sampler

import (
	"context"
	"encoding/hex"
	"errors"
	"hash/fnv"
	"io"
	"net/http"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

var ErrClosed = errors.New("sampler is closed")

type Config struct {
	Shards, MaxTraces, MaxBytes, MaxTraceBytes int
	TraceTimeout, LatencyThreshold             time.Duration
	KeepErrors                                 bool
	KeepStatusCodes                            []uint64
	Attributes                                 map[string]string
	RootAttributes                             map[string]string
	SampleRate                                 float64
	Seed                                       uint64
	Overflow                                   string
}
type traceState struct {
	id          [16]byte
	spans       []bufferedSpan
	size        int
	first, last time.Time
	err         bool
	status      map[uint64]bool
	attrs       map[string]string
	latency     time.Duration
	rootAttrs   map[string]string
}
type bufferedSpan struct{ raw, resourceFields, scopeFields []byte }
type shard struct {
	sync.Mutex
	traces map[[16]byte]*traceState
}
type Metrics struct {
	Received, Kept, Dropped, Timeouts, Overflows, ShutdownFlush, ShutdownDrop atomic.Int64
	ExportErrors, BufferedTraces, BufferedBytes                               atomic.Int64
}
type Snapshot struct{ Received, Kept, Dropped, Timeouts, Overflows, ExportErrors, ShutdownFlush, ShutdownDrop, BufferedTraces, BufferedBytes int64 }
type DecisionReason string

const (
	ReasonPolicyKeep DecisionReason = "policy_keep"
	ReasonPolicyDrop DecisionReason = "policy_drop"
	ReasonOverflow   DecisionReason = "overflow"
	ReasonIncomplete DecisionReason = "incomplete_timeout"
	ReasonShutdown   DecisionReason = "shutdown"
)

type Decision struct {
	TraceID [16]byte
	Keep    bool
	Reason  DecisionReason
	Spans   int
}

func (m *Metrics) Snapshot() Snapshot {
	return Snapshot{m.Received.Load(), m.Kept.Load(), m.Dropped.Load(), m.Timeouts.Load(), m.Overflows.Load(), m.ExportErrors.Load(), m.ShutdownFlush.Load(), m.ShutdownDrop.Load(), m.BufferedTraces.Load(), m.BufferedBytes.Load()}
}

type Sampler struct {
	cfg        Config
	shards     []shard
	metrics    Metrics
	out        func([]byte) error
	decision   func(Decision)
	seed       uint64
	stop, done chan struct{}
	mu         sync.Mutex
	closed     bool
	flushMu    sync.Mutex
}

func New(cfg Config, output func([]byte) error) (*Sampler, error) {
	if cfg.SampleRate < 0 || cfg.SampleRate > 1 {
		return nil, errors.New("sample-rate must be between 0 and 1")
	}
	if cfg.Shards <= 0 {
		cfg.Shards = 16
	}
	if cfg.MaxTraces <= 0 || cfg.MaxBytes <= 0 || cfg.MaxTraceBytes <= 0 {
		return nil, errors.New("max-traces, max-bytes and max-trace-bytes must be positive")
	}
	if cfg.MaxTraceBytes > cfg.MaxBytes {
		return nil, errors.New("max-trace-bytes cannot exceed max-bytes")
	}
	if cfg.TraceTimeout <= 0 {
		cfg.TraceTimeout = 5 * time.Second
	}
	if cfg.Overflow == "" {
		cfg.Overflow = "oldest"
	}
	if cfg.Overflow != "oldest" && cfg.Overflow != "drop-newest" {
		return nil, errors.New("overflow must be oldest or drop-newest")
	}
	s := &Sampler{cfg: cfg, shards: make([]shard, cfg.Shards), out: output, seed: cfg.Seed, stop: make(chan struct{}), done: make(chan struct{})}
	for i := range s.shards {
		s.shards[i].traces = map[[16]byte]*traceState{}
	}
	go s.expirer()
	return s, nil
}
func (s *Sampler) Metrics() *Metrics { return &s.metrics }
func cloneAttrs(a map[string]string) map[string]string {
	b := make(map[string]string, len(a))
	for k, v := range a {
		b[k] = v
	}
	return b
}
func (s *Sampler) SetDecisionHook(h func(Decision)) { s.decision = h }
func (s *Sampler) index(id [16]byte) int {
	h := fnv.New32a()
	_, _ = h.Write(id[:])
	return int(h.Sum32() % uint32(len(s.shards)))
}

// Ingest validates the complete request before mutating buffered state. A global
// mutex makes count/byte admission atomic while shard locks protect each trace.
func (s *Sampler) Ingest(b []byte) error {
	_, spans, err := parseRequest(b)
	if err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return ErrClosed
	}
	s.metrics.Received.Add(int64(len(spans)))
	byID := map[[16]byte][]span{}
	for _, sp := range spans {
		byID[sp.traceID] = append(byID[sp.traceID], sp)
	}
	if s.cfg.Overflow == "drop-newest" {
		newCount := int64(0)
		newBytes := int64(0)
		traceTooLarge := false
		for id, group := range byID {
			sz := totalSpanBytes(group)
			if sz > s.cfg.MaxTraceBytes {
				traceTooLarge = true
			}
			sh := &s.shards[s.index(id)]
			sh.Lock()
			t := sh.traces[id]
			sh.Unlock()
			if t == nil {
				newCount++
			} else {
				newBytes -= int64(t.size)
				if t.size+sz > s.cfg.MaxTraceBytes {
					traceTooLarge = true
				}
			}
			newBytes += int64(sz)
		}
		// Treat the whole request as one admission unit. This avoids partially
		// accepting a batch when a later trace in it cannot fit.
		if traceTooLarge || s.metrics.BufferedTraces.Load()+newCount > int64(s.cfg.MaxTraces) || s.metrics.BufferedBytes.Load()+newBytes > int64(s.cfg.MaxBytes) {
			s.metrics.Overflows.Add(1)
			s.metrics.Dropped.Add(int64(len(spans)))
			if s.decision != nil {
				for id, group := range byID {
					s.decision(Decision{TraceID: id, Keep: false, Reason: ReasonOverflow, Spans: len(group)})
				}
			}
			return nil
		}
	}
	for id, group := range byID {
		sz := totalSpanBytes(group)
		if sz > s.cfg.MaxTraceBytes {
			s.metrics.Overflows.Add(1)
			s.metrics.Dropped.Add(int64(len(group)))
			if s.decision != nil {
				s.decision(Decision{TraceID: id, Keep: false, Reason: ReasonOverflow, Spans: len(group)})
			}
			continue
		}
		sh := &s.shards[s.index(id)]
		sh.Lock()
		t := sh.traces[id]
		if t == nil {
			t = &traceState{id: id, first: time.Now(), status: map[uint64]bool{}, attrs: map[string]string{}, rootAttrs: map[string]string{}}
			sh.traces[id] = t
			s.metrics.BufferedTraces.Add(1)
		}
		if t.size+sz > s.cfg.MaxTraceBytes {
			delete(sh.traces, id)
			s.metrics.BufferedTraces.Add(-1)
			s.metrics.BufferedBytes.Add(-int64(t.size))
			sh.Unlock()
			s.metrics.Overflows.Add(1)
			s.metrics.Dropped.Add(int64(len(t.spans) + len(group)))
			if s.decision != nil {
				s.decision(Decision{TraceID: id, Keep: false, Reason: ReasonOverflow, Spans: len(t.spans) + len(group)})
			}
			continue
		}
		t.last = time.Now()
		for _, sp := range group {
			t.spans = append(t.spans, bufferedSpan{raw: sp.wire, resourceFields: sp.resourceFields, scopeFields: sp.scopeFields})
			t.size += len(sp.wire)
			t.status[sp.status] = true
			if sp.status == 2 {
				t.err = true
			}
			if sp.parentID == ([8]byte{}) {
				t.rootAttrs = cloneAttrs(sp.attrs)
			}
			for k, v := range sp.attrs {
				t.attrs[k] = v
			}
			if sp.start > 0 && sp.end >= sp.start {
				d := time.Duration(sp.end - sp.start)
				if d > t.latency {
					t.latency = d
				}
			}
		}
		s.metrics.BufferedBytes.Add(int64(sz))
		sh.Unlock()
	}
	s.enforceBounds()
	return nil
}
func totalSpanBytes(spans []span) int {
	n := 0
	for _, x := range spans {
		n += len(x.wire)
	}
	return n
}

func (s *Sampler) enforceBounds() {
	for s.metrics.BufferedTraces.Load() > int64(s.cfg.MaxTraces) || s.metrics.BufferedBytes.Load() > int64(s.cfg.MaxBytes) {
		if s.cfg.Overflow == "drop-newest" {
			return
		}
		var victim [16]byte
		var victimShard *shard
		var stamp time.Time
		found := false
		for i := range s.shards {
			sh := &s.shards[i]
			sh.Lock()
			for id, t := range sh.traces {
				if !found || t.first.Before(stamp) {
					victim, victimShard, stamp, found = id, sh, t.first, true
				}
			}
			sh.Unlock()
		}
		if !found {
			return
		}
		sh := victimShard
		sh.Lock()
		t := sh.traces[victim]
		// The global admission mutex is held by Ingest, so this trace cannot be replaced.
		if t != nil {
			delete(sh.traces, victim)
			s.metrics.BufferedBytes.Add(-int64(t.size))
			s.metrics.BufferedTraces.Add(-1)
			s.metrics.Overflows.Add(1)
			s.metrics.Dropped.Add(int64(len(t.spans)))
			if s.decision != nil {
				s.decision(Decision{TraceID: victim, Keep: false, Reason: ReasonOverflow, Spans: len(t.spans)})
			}
		}
		sh.Unlock()
	}
}
func (s *Sampler) keep(t *traceState) bool {
	if s.cfg.KeepErrors && t.err {
		return true
	}
	for _, c := range s.cfg.KeepStatusCodes {
		if t.status[c] {
			return true
		}
	}
	if s.cfg.LatencyThreshold > 0 && t.latency >= s.cfg.LatencyThreshold {
		return true
	}
	for k, v := range s.cfg.Attributes {
		if t.attrs[k] == v {
			return true
		}
	}
	for k, v := range s.cfg.RootAttributes {
		if t.rootAttrs[k] == v {
			return true
		}
	}
	if s.cfg.SampleRate >= 1 {
		return true
	}
	if s.cfg.SampleRate > 0 {
		h := fnv.New64a()
		var seed [8]byte
		for i := range seed {
			seed[i] = byte(s.seed >> (56 - 8*i))
		}
		_, _ = h.Write(seed[:])
		_, _ = h.Write(t.id[:])
		if h.Sum64() < uint64(s.cfg.SampleRate*float64(^uint64(0))) {
			return true
		}
	}
	return false
}
func (s *Sampler) encodeTrace(t *traceState) []byte {
	type grouping struct {
		resource, scope []byte
		spans           [][]byte
	}
	groups := make([]grouping, 0)
	index := make(map[string]int)
	for _, sp := range t.spans {
		key := string(sp.resourceFields) + "\x00" + string(sp.scopeFields)
		i, ok := index[key]
		if !ok {
			i = len(groups)
			index[key] = i
			groups = append(groups, grouping{resource: sp.resourceFields, scope: sp.scopeFields})
		}
		groups[i].spans = append(groups[i].spans, sp.raw)
	}
	var out []byte
	for _, g := range groups {
		var scope []byte
		scope = append(scope, g.scope...)
		for _, raw := range g.spans {
			scope = append(scope, bytesField(2, raw)...)
		}
		var resource []byte
		resource = append(resource, g.resource...)
		resource = append(resource, bytesField(2, scope)...)
		out = append(out, bytesField(1, resource)...)
	}
	return out
}
func (s *Sampler) flush(sh *shard, id [16]byte, timeout, shutdown bool) {
	s.flushMu.Lock()
	defer s.flushMu.Unlock()
	sh.Lock()
	t := sh.traces[id]
	if t == nil {
		sh.Unlock()
		return
	}
	delete(sh.traces, id)
	s.metrics.BufferedTraces.Add(-1)
	s.metrics.BufferedBytes.Add(-int64(t.size))
	sh.Unlock()
	keep := s.keep(t)
	if keep && s.out != nil {
		if err := s.out(s.encodeTrace(t)); err != nil {
			s.metrics.ExportErrors.Add(1)
			keep = false
		}
	}
	if keep {
		s.metrics.Kept.Add(int64(len(t.spans)))
	} else {
		s.metrics.Dropped.Add(int64(len(t.spans)))
	}
	if timeout {
		s.metrics.Timeouts.Add(1)
	}
	if s.decision != nil {
		reason := ReasonPolicyDrop
		if keep {
			reason = ReasonPolicyKeep
		}
		if timeout && !keep {
			reason = ReasonIncomplete
		}
		if shutdown {
			reason = ReasonShutdown
		}
		s.decision(Decision{TraceID: id, Keep: keep, Reason: reason, Spans: len(t.spans)})
	}
	if shutdown {
		if keep {
			s.metrics.ShutdownFlush.Add(1)
		} else {
			s.metrics.ShutdownDrop.Add(1)
		}
	}
}
func (s *Sampler) expirer() {
	tick := time.NewTicker(minDuration(s.cfg.TraceTimeout/4, 100*time.Millisecond))
	defer tick.Stop()
	defer close(s.done)
	for {
		select {
		case <-s.stop:
			return
		case now := <-tick.C:
			for i := range s.shards {
				sh := &s.shards[i]
				sh.Lock()
				ids := [][16]byte{}
				for id, t := range sh.traces {
					if now.Sub(t.last) >= s.cfg.TraceTimeout {
						ids = append(ids, id)
					}
				}
				sh.Unlock()
				for _, id := range ids {
					s.flush(sh, id, true, false)
				}
			}
		}
	}
}
func minDuration(a, b time.Duration) time.Duration {
	if a <= 0 || a > b {
		return b
	}
	return a
}
func (s *Sampler) Shutdown(ctx context.Context) error {
	s.mu.Lock()
	if s.closed {
		s.mu.Unlock()
		return nil
	}
	s.closed = true
	close(s.stop)
	s.mu.Unlock()
	select {
	case <-s.done:
	case <-ctx.Done():
		return ctx.Err()
	}
	for i := range s.shards {
		sh := &s.shards[i]
		sh.Lock()
		ids := make([][16]byte, 0, len(sh.traces))
		for id := range sh.traces {
			ids = append(ids, id)
		}
		sh.Unlock()
		for _, id := range ids {
			s.flush(sh, id, false, true)
		}
	}
	if ctx.Err() != nil {
		return ctx.Err()
	}
	return nil
}
func (s *Sampler) Handler(next func([]byte) error) http.Handler {
	if next == nil {
		next = s.out
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" {
			http.Error(w, "POST required", 405)
			return
		}
		ct := strings.TrimSpace(strings.Split(r.Header.Get("Content-Type"), ";")[0])
		if ct != "application/x-protobuf" && ct != "application/protobuf" {
			http.Error(w, "unsupported content type", 415)
			return
		}
		b, e := io.ReadAll(io.LimitReader(r.Body, (16<<20)+1))
		if e != nil {
			http.Error(w, e.Error(), 400)
			return
		}
		if len(b) > 16<<20 {
			http.Error(w, "request too large", 413)
			return
		}
		if e = s.Ingest(b); e != nil {
			if errors.Is(e, ErrClosed) {
				http.Error(w, e.Error(), 503)
			} else {
				http.Error(w, e.Error(), 400)
			}
			return
		}
		w.Header().Set("Content-Type", "application/x-protobuf")
		w.WriteHeader(200)
		_, _ = w.Write([]byte{0x0a, 0x00})
	})
}
func (s *Sampler) MetricsHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		m := s.metrics.Snapshot()
		w.Header().Set("Content-Type", "text/plain; version=0.0.4")
		lines := [][2]string{{"otel_tail_received_spans_total", strconv.FormatInt(m.Received, 10)}, {"otel_tail_kept_spans_total", strconv.FormatInt(m.Kept, 10)}, {"otel_tail_dropped_spans_total", strconv.FormatInt(m.Dropped, 10)}, {"otel_tail_timeouts_total", strconv.FormatInt(m.Timeouts, 10)}, {"otel_tail_overflows_total", strconv.FormatInt(m.Overflows, 10)}, {"otel_tail_export_errors_total", strconv.FormatInt(m.ExportErrors, 10)}, {"otel_tail_shutdown_flush_total", strconv.FormatInt(m.ShutdownFlush, 10)}, {"otel_tail_shutdown_drop_total", strconv.FormatInt(m.ShutdownDrop, 10)}, {"otel_tail_buffered_traces", strconv.FormatInt(m.BufferedTraces, 10)}, {"otel_tail_buffered_bytes", strconv.FormatInt(m.BufferedBytes, 10)}}
		for _, x := range lines {
			_, _ = io.WriteString(w, x[0]+" "+x[1]+"\n")
		}
	})
}
func TraceID(id [16]byte) string                            { return hex.EncodeToString(id[:]) }
func ContextShutdown(ctx context.Context, s *Sampler) error { return s.Shutdown(ctx) }
