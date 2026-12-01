package sampler

import (
	"context"
	"encoding/binary"
	"net/http/httptest"
	"sync"
	"testing"
	"time"
)

func uvT(v uint64) []byte { var b [10]byte; n := binary.PutUvarint(b[:], v); return b[:n] }
func fT(n int, b []byte) []byte {
	o := uvT(uint64(n<<3 | 2))
	o = append(o, uvT(uint64(len(b)))...)
	return append(o, b...)
}
func testSpan(id byte, status uint64, attr bool) []byte {
	tr := make([]byte, 16)
	tr[15] = id
	sp := make([]byte, 8)
	sp[7] = id
	var b []byte
	b = append(b, fT(1, tr)...)
	b = append(b, fT(2, sp)...)
	b = append(b, append([]byte{0x39}, uint64FieldT(1_000_000)...)...)
	b = append(b, append([]byte{0x41}, uint64FieldT(5_000_000)...)...)
	if attr {
		kv := append(fT(1, []byte("tier")), fT(2, fT(1, []byte("gold")))...)
		b = append(b, fT(9, kv)...)
	}
	st := append(uvT(24), uvT(status)...)
	b = append(b, fT(15, st)...)
	return b
}
func uint64FieldT(v uint64) []byte {
	b := make([]byte, 8)
	binary.LittleEndian.PutUint64(b, v)
	return b
}
func request(spans ...[]byte) []byte {
	scope := []byte{}
	for _, s := range spans {
		scope = append(scope, fT(2, s)...)
	}
	return fT(1, fT(2, scope))
}

type capture struct {
	mu  sync.Mutex
	out [][]byte
}

func newTest(t *testing.T, c Config) (*Sampler, *capture) {
	t.Helper()
	cap := &capture{}
	s, e := New(c, func(b []byte) error {
		cap.mu.Lock()
		cap.out = append(cap.out, append([]byte(nil), b...))
		cap.mu.Unlock()
		return nil
	})
	if e != nil {
		t.Fatal(e)
	}
	return s, cap
}
func TestTraceLevelKeepDropAndPolicies(t *testing.T) {
	c := Config{MaxTraces: 20, MaxBytes: 1 << 20, MaxTraceBytes: 1 << 16, TraceTimeout: time.Hour, KeepErrors: true, Attributes: map[string]string{"tier": "gold"}}
	s, cap := newTest(t, c)
	_ = s.Ingest(request(testSpan(1, 0, false)))
	_ = s.Ingest(request(testSpan(1, 2, false)))
	_ = s.Ingest(request(testSpan(2, 0, false)))
	_ = s.Ingest(request(testSpan(3, 0, true)))
	_ = s.Shutdown(context.Background())
	cap.mu.Lock()
	defer cap.mu.Unlock()
	if len(cap.out) != 2 {
		t.Fatalf("outputs=%d", len(cap.out))
	}
	m := s.Metrics().Snapshot()
	if m.Kept != 3 || m.Dropped != 1 {
		t.Fatalf("metrics=%+v", m)
	}
}
func TestTimeoutAndShutdown(t *testing.T) {
	s, cap := newTest(t, Config{MaxTraces: 10, MaxBytes: 1 << 20, MaxTraceBytes: 1 << 16, TraceTimeout: 30 * time.Millisecond, KeepErrors: true})
	_ = s.Ingest(request(testSpan(1, 2, false)))
	deadline := time.Now().Add(time.Second)
	for s.Metrics().Snapshot().Timeouts == 0 && time.Now().Before(deadline) {
		time.Sleep(5 * time.Millisecond)
	}
	_ = s.Ingest(request(testSpan(2, 2, false)))
	_ = s.Shutdown(context.Background())
	cap.mu.Lock()
	defer cap.mu.Unlock()
	if len(cap.out) != 2 {
		t.Fatalf("outputs=%d", len(cap.out))
	}
	m := s.Metrics().Snapshot()
	if m.ShutdownFlush != 1 || m.BufferedTraces != 0 || m.BufferedBytes != 0 {
		t.Fatalf("metrics=%+v", m)
	}
}
func TestOverflowBoundsAndHandler(t *testing.T) {
	s, _ := newTest(t, Config{Shards: 2, MaxTraces: 1, MaxBytes: 1 << 20, MaxTraceBytes: 1 << 16, TraceTimeout: time.Hour})
	defer s.Shutdown(context.Background())
	_ = s.Ingest(request(testSpan(1, 0, false)))
	_ = s.Ingest(request(testSpan(2, 0, false)))
	m := s.Metrics().Snapshot()
	if m.BufferedTraces > 1 || m.Overflows == 0 {
		t.Fatalf("metrics=%+v", m)
	}
	req := httptest.NewRequest("POST", "/v1/traces", nil)
	req.Header.Set("Content-Type", "application/x-protobuf")
	w := httptest.NewRecorder()
	s.Handler(nil).ServeHTTP(w, req)
	if w.Code != 200 {
		t.Fatalf("status=%d", w.Code)
	}
}
func TestPerTraceOverflowAndAttributePolicy(t *testing.T) {
	s, cap := newTest(t, Config{MaxTraces: 10, MaxBytes: 1 << 20, MaxTraceBytes: 180, TraceTimeout: time.Hour, Attributes: map[string]string{"tier": "gold"}})
	_ = s.Ingest(request(testSpan(1, 0, true)))
	_ = s.Ingest(request(testSpan(1, 0, true)))
	_ = s.Ingest(request(testSpan(2, 0, false)))
	_ = s.Shutdown(context.Background())
	cap.mu.Lock()
	defer cap.mu.Unlock()
	if len(cap.out) != 1 {
		t.Fatalf("outputs=%d", len(cap.out))
	}
	if s.Metrics().Snapshot().Overflows != 0 {
		t.Fatalf("unexpected overflow: %+v", s.Metrics().Snapshot())
	}
}

func TestForwardedOTLPIsValidAndPreservesAllSpans(t *testing.T) {
	var got []byte
	s, _ := newTest(t, Config{MaxTraces: 10, MaxBytes: 1 << 20, MaxTraceBytes: 1 << 16, TraceTimeout: time.Hour, KeepErrors: true})
	s.out = func(b []byte) error { got = append([]byte(nil), b...); return nil }
	if err := s.Ingest(request(testSpan(8, 0, false), testSpan(8, 2, true))); err != nil {
		t.Fatal(err)
	}
	if err := s.Shutdown(context.Background()); err != nil {
		t.Fatal(err)
	}
	_, spans, err := parseRequest(got)
	if err != nil {
		t.Fatalf("forwarded request is invalid OTLP protobuf: %v", err)
	}
	if len(spans) != 2 {
		t.Fatalf("forwarded spans=%d, want complete trace", len(spans))
	}
}

func TestIngestRejectsOversizedTraceWithoutLeakingBuffer(t *testing.T) {
	s, _ := newTest(t, Config{MaxTraces: 2, MaxBytes: 1 << 20, MaxTraceBytes: 64, TraceTimeout: time.Hour})
	defer s.Shutdown(context.Background())
	if err := s.Ingest(request(testSpan(9, 0, false))); err != nil {
		t.Fatal(err)
	}
	m := s.Metrics().Snapshot()
	if m.BufferedTraces != 1 || m.BufferedBytes == 0 || m.Overflows != 0 {
		t.Fatalf("metrics=%+v", m)
	}
}
func TestLatencyAndStatusPolicies(t *testing.T) {
	for _, tc := range []struct {
		name string
		cfg  Config
		span []byte
		keep bool
	}{
		{"latency", Config{LatencyThreshold: 3 * time.Millisecond}, testSpan(4, 0, false), true},
		{"status", Config{KeepStatusCodes: []uint64{2}}, testSpan(5, 2, false), true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			tc.cfg.MaxTraces = 5
			tc.cfg.MaxBytes = 1 << 20
			tc.cfg.MaxTraceBytes = 1 << 16
			tc.cfg.TraceTimeout = time.Hour
			s, cap := newTest(t, tc.cfg)
			_ = s.Ingest(request(tc.span))
			_ = s.Shutdown(context.Background())
			m := s.Metrics().Snapshot()
			if tc.keep && m.Kept != 1 {
				t.Fatalf("policy failed: %+v", m)
			}
			if len(cap.out) != 1 {
				t.Fatalf("outputs=%d", len(cap.out))
			}
		})
	}
}
