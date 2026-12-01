package sampler

import (
	"context"
	"encoding/hex"
	"errors"
	"hash/fnv"
	"net/http"
	"strconv"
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
	Overflow                                   string
}
type traceState struct {
	spans       []bufferedSpan
	size        int
	first, last time.Time
	err         bool
	status      map[uint64]bool
	attrs       map[string]string
	latency     time.Duration
	hasTime     bool
}
type bufferedSpan struct {
	raw, resourceRaw, scopeRaw []byte
}
type shard struct {
	sync.Mutex
	traces map[[16]byte]*traceState
	bytes  int
}
type Metrics struct {
	Received, Kept, Dropped, Timeouts, Overflows, ShutdownFlush, ShutdownDrop atomic.Int64
	ExportErrors                                                              atomic.Int64
	BufferedTraces, BufferedBytes                                             atomic.Int64
}
type Snapshot struct{ Received, Kept, Dropped, Timeouts, Overflows, ExportErrors, ShutdownFlush, ShutdownDrop, BufferedTraces, BufferedBytes int64 }

func (m *Metrics) Snapshot() Snapshot {
	return Snapshot{m.Received.Load(), m.Kept.Load(), m.Dropped.Load(), m.Timeouts.Load(), m.Overflows.Load(), m.ExportErrors.Load(), m.ShutdownFlush.Load(), m.ShutdownDrop.Load(), m.BufferedTraces.Load(), m.BufferedBytes.Load()}
}

type Sampler struct {
	cfg     Config
	shards  []shard
	metrics Metrics
	out     func([]byte) error
	stop    chan struct{}
	done    chan struct{}
	mu      sync.Mutex
	closed  bool
}

func New(cfg Config, output func([]byte) error) (*Sampler, error) {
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
	s := &Sampler{cfg: cfg, shards: make([]shard, cfg.Shards), out: output, stop: make(chan struct{}), done: make(chan struct{})}
	for i := range s.shards {
		s.shards[i].traces = map[[16]byte]*traceState{}
	}
	go s.expirer()
	return s, nil
}
func (s *Sampler) Metrics() *Metrics { return &s.metrics }
func (s *Sampler) index(id [16]byte) int {
	h := fnv.New32a()
	_, _ = h.Write(id[:])
	return int(h.Sum32() % uint32(len(s.shards)))
}
func (s *Sampler) Ingest(b []byte) error {
	rs, spans, e := parseRequest(b)
	if e != nil {
		return e
	}
	s.mu.Lock()
	closed := s.closed
	s.mu.Unlock()
	if closed {
		return ErrClosed
	}
	s.metrics.Received.Add(int64(len(spans)))
	byID := map[[16]byte][]span{}
	for _, sp := range spans {
		byID[sp.traceID] = append(byID[sp.traceID], sp)
	}
	for id, group := range byID {
		sh := &s.shards[s.index(id)]
		sh.Lock()
		t := sh.traces[id]
		if t == nil {
			t = &traceState{first: time.Now(), status: map[uint64]bool{}, attrs: map[string]string{}}
			sh.traces[id] = t
			s.metrics.BufferedTraces.Add(1)
		}
		t.last = time.Now()
		if t.size+totalSpanBytes(group) > s.cfg.MaxTraceBytes {
			delete(sh.traces, id)
			s.metrics.BufferedTraces.Add(-1)
			s.metrics.BufferedBytes.Add(-int64(t.size))
			sh.bytes -= t.size
			s.metrics.Overflows.Add(1)
			s.metrics.Dropped.Add(int64(len(t.spans) + len(group)))
			sh.Unlock()
			continue
		}
		for _, sp := range group {
			t.spans = append(t.spans, bufferedSpan{raw: sp.wire, resourceRaw: sp.resourceRaw, scopeRaw: sp.scopeRaw})
			t.size += len(sp.wire)
			sh.bytes += len(sp.wire)
			t.status[sp.status] = true
			if sp.status == 2 {
				t.err = true
			}
			for k, v := range sp.attrs {
				t.attrs[k] = v
			}
			if sp.start > 0 && sp.end >= sp.start {
				d := time.Duration(sp.end - sp.start)
				if !t.hasTime || d > t.latency {
					t.latency = d
				}
				t.hasTime = true
			}
		}
		_ = rs
		s.metrics.BufferedBytes.Add(int64(totalSpanBytes(group)))
		sh.Unlock()
	}
	s.enforceBounds()
	return nil
}
func totalSpanBytes(s []span) int {
	n := 0
	for _, x := range s {
		n += len(x.wire)
	}
	return n
}
func (s *Sampler) enforceBounds() {
	for s.metrics.BufferedTraces.Load() > int64(s.cfg.MaxTraces) || s.metrics.BufferedBytes.Load() > int64(s.cfg.MaxBytes) {
		var chosen *shard
		var id [16]byte
		var oldest time.Time
		found := false
		for i := range s.shards {
			sh := &s.shards[i]
			sh.Lock()
			for k, t := range sh.traces {
				if !found || t.first.Before(oldest) {
					found = true
					chosen = sh
					id = k
					oldest = t.first
				}
			}
			sh.Unlock()
		}
		if !found {
			return
		}
		chosen.Lock()
		t := chosen.traces[id]
		if t != nil {
			if s.cfg.Overflow == "drop-newest" { // Evict the just-created/latest trace when it violates the global bound.
				var newestID [16]byte
				var newest time.Time
				for k, x := range chosen.traces {
					if x.first.After(newest) {
						newest = x.first
						newestID = k
					}
				}
				if newestID != ([16]byte{}) {
					id = newestID
					t = chosen.traces[id]
				}
			}
			delete(chosen.traces, id)
			chosen.bytes -= t.size
			s.metrics.BufferedBytes.Add(-int64(t.size))
			s.metrics.BufferedTraces.Add(-1)
			s.metrics.Overflows.Add(1)
			s.metrics.Dropped.Add(1)
		}
		chosen.Unlock()
	}
}
func (s *Sampler) keep(t *traceState) bool {
	if s.cfg.KeepErrors && t.err {
		return true
	}
	for _, code := range s.cfg.KeepStatusCodes {
		if t.status[code] {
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
	return false
}
func (s *Sampler) flush(sh *shard, id [16]byte, timeout, shutdown bool) {
	sh.Lock()
	t := sh.traces[id]
	if t == nil {
		sh.Unlock()
		return
	}
	delete(sh.traces, id)
	sh.bytes -= t.size
	s.metrics.BufferedBytes.Add(-int64(t.size))
	s.metrics.BufferedTraces.Add(-1)
	sh.Unlock()
	keep := s.keep(t)
	if keep {
		var payload []byte
		for _, bs := range t.spans {
			scope := bytesField(2, bs.raw)
			resource := bytesField(2, scope)
			payload = append(payload, bytesField(1, resource)...)
		}
		if len(payload) > 0 && s.out != nil {
			if e := s.out(payload); e != nil {
				s.metrics.ExportErrors.Add(1)
				keep = false
			}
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
				ids := make([][16]byte, 0)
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
	if a <= 0 {
		return b
	}
	if a < b {
		return a
	}
	return b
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
		if r.Header.Get("Content-Type") != "application/x-protobuf" && r.Header.Get("Content-Type") != "application/protobuf" {
			http.Error(w, "unsupported content type", 415)
			return
		}
		b, e := readBounded(r, 16<<20)
		if e != nil {
			http.Error(w, e.Error(), 413)
			return
		}
		e = s.Ingest(b)
		if e != nil {
			http.Error(w, e.Error(), 400)
			return
		}
		w.Header().Set("Content-Type", "application/x-protobuf")
		w.WriteHeader(200)
		_, _ = w.Write([]byte{0x0a, 0x00})
	})
}
func readBounded(r *http.Request, n int64) ([]byte, error) {
	b := make([]byte, 0)
	buf := make([]byte, 32<<10)
	for {
		m, e := r.Body.Read(buf)
		if len(b)+m > int(n) {
			return nil, errors.New("request too large")
		}
		b = append(b, buf[:m]...)
		if e != nil {
			if e.Error() == "EOF" {
				return b, nil
			}
			return nil, e
		}
	}
}
func (s *Sampler) MetricsHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		m := s.metrics.Snapshot()
		w.Header().Set("Content-Type", "text/plain; version=0.0.4")
		lines := [][2]string{{"otel_tail_received_spans_total", strconv.FormatInt(m.Received, 10)}, {"otel_tail_kept_spans_total", strconv.FormatInt(m.Kept, 10)}, {"otel_tail_dropped_spans_total", strconv.FormatInt(m.Dropped, 10)}, {"otel_tail_timeouts_total", strconv.FormatInt(m.Timeouts, 10)}, {"otel_tail_overflows_total", strconv.FormatInt(m.Overflows, 10)}, {"otel_tail_export_errors_total", strconv.FormatInt(m.ExportErrors, 10)}, {"otel_tail_shutdown_flush_total", strconv.FormatInt(m.ShutdownFlush, 10)}, {"otel_tail_shutdown_drop_total", strconv.FormatInt(m.ShutdownDrop, 10)}, {"otel_tail_buffered_traces", strconv.FormatInt(m.BufferedTraces, 10)}, {"otel_tail_buffered_bytes", strconv.FormatInt(m.BufferedBytes, 10)}}
		for _, x := range lines {
			_, _ = w.Write([]byte(x[0] + " " + x[1] + "\n"))
		}
	})
}
func TraceID(id [16]byte) string                            { return hex.EncodeToString(id[:]) }
func ContextShutdown(ctx context.Context, s *Sampler) error { return s.Shutdown(ctx) }
