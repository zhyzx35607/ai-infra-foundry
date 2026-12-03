package exporter

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"otlp-tail-sampling-gateway/internal/otlp"
)

func TestBatchMergeRetryAndDrain(t *testing.T) {
	started := make(chan struct{})
	release := make(chan struct{})
	var calls atomic.Int32
	var bodies [][]byte
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Content-Type") != "application/json" {
			t.Errorf("content type = %q", r.Header.Get("Content-Type"))
		}
		body, err := io.ReadAll(r.Body)
		if err != nil {
			t.Errorf("read body: %v", err)
		}
		bodies = append(bodies, body)
		call := calls.Add(1)
		if call == 1 {
			close(started)
			<-release
		}
		if call == 2 {
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}
		w.WriteHeader(http.StatusOK)
	}))
	defer server.Close()

	e, err := New(Config{
		Endpoint: server.URL, QueueCapacity: 8, QueueBytes: 1 << 20,
		MaxBatchRequests: 2, MaxBatchTraces: 8, MaxBatchSpans: 8,
		MaxBatchBytes: 1 << 20, Timeout: time.Second, Retries: 1, Backoff: time.Millisecond,
	})
	if err != nil {
		t.Fatal(err)
	}
	for i := 1; i <= 3; i++ {
		if !e.Submit(request(t, i)) {
			t.Fatalf("Submit(%d) rejected", i)
		}
		if i == 1 {
			select {
			case <-started:
			case <-time.After(time.Second):
				t.Fatal("first export did not start")
			}
		}
	}
	close(release)
	if err := e.Close(context.Background()); err != nil {
		t.Fatal(err)
	}
	stats := e.Stats()
	if stats.ExportedRequests != 3 || stats.ExportedTraces != 3 || stats.ExportedSpans != 3 {
		t.Fatalf("unexpected success counters: %+v", stats)
	}
	if stats.Attempts != 3 || stats.RetryAttempts != 1 || stats.FailedRequests != 0 {
		t.Fatalf("retry counters = %+v", stats)
	}
	if len(bodies) != 3 { // first batch, failed second batch, its retry
		t.Fatalf("got %d upstream POSTs, want 3", len(bodies))
	}
	var merged struct {
		ResourceSpans []json.RawMessage `json:"resourceSpans"`
	}
	if err := json.Unmarshal(bodies[1], &merged); err != nil {
		t.Fatal(err)
	}
	if len(merged.ResourceSpans) != 2 {
		t.Fatalf("batched payload has %d resource groups, want 2", len(merged.ResourceSpans))
	}
}

func TestSubmitShedsOverloadAndCloseDeadlineCountsDrops(t *testing.T) {
	started := make(chan struct{})
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		close(started)
		select {
		case <-r.Context().Done():
		case <-time.After(100 * time.Millisecond):
		}
	}))
	defer server.Close()
	e, err := New(Config{Endpoint: server.URL, QueueCapacity: 1, QueueBytes: 1 << 20, MaxBatchBytes: 1 << 20, Timeout: 5 * time.Second})
	if err != nil {
		t.Fatal(err)
	}
	if !e.Submit(request(t, 1)) {
		t.Fatal("first request rejected")
	}
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("export did not start")
	}
	if !e.Submit(request(t, 2)) {
		t.Fatal("request within queue capacity rejected")
	}
	if e.Submit(request(t, 3)) {
		t.Fatal("overload request was accepted")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	if err := e.Close(ctx); err != context.DeadlineExceeded {
		t.Fatalf("Close error = %v, want deadline exceeded", err)
	}
	deadline := time.Now().Add(time.Second)
	for e.Stats().InFlightBatches != 0 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	stats := e.Stats()
	if stats.DroppedOverload != 1 || stats.DroppedShutdown != 2 || stats.QueuedBytes != 0 {
		t.Fatalf("drop counters = %+v", stats)
	}
}

func TestSubmitRejectsSingleRequestOverBatchPolicy(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {}))
	defer server.Close()
	base := Config{Endpoint: server.URL, QueueCapacity: 4, QueueBytes: 1 << 20, MaxBatchBytes: 1 << 20}

	traceLimited := base
	traceLimited.MaxBatchTraces = 1
	traceLimited.MaxBatchSpans = 8
	e, err := New(traceLimited)
	if err != nil {
		t.Fatal(err)
	}
	tooManyTraces := request(t, 1)
	tooManyTraces.ResourceSpans = append(tooManyTraces.ResourceSpans, request(t, 2).ResourceSpans...)
	if e.Submit(tooManyTraces) {
		t.Fatal("request over the single-item trace limit was accepted")
	}
	if err := e.Close(context.Background()); err != nil {
		t.Fatal(err)
	}
	if got := e.Stats().DroppedOversize; got != 1 {
		t.Fatalf("trace-limit drops = %d, want 1", got)
	}

	spanLimited := base
	spanLimited.MaxBatchTraces = 8
	spanLimited.MaxBatchSpans = 1
	e, err = New(spanLimited)
	if err != nil {
		t.Fatal(err)
	}
	tooManySpans := request(t, 1)
	duplicate := tooManySpans.ResourceSpans[0].ScopeSpans[0].Spans[0]
	tooManySpans.ResourceSpans[0].ScopeSpans[0].Spans = append(tooManySpans.ResourceSpans[0].ScopeSpans[0].Spans, duplicate)
	if e.Submit(tooManySpans) {
		t.Fatal("request over the single-item span limit was accepted")
	}
	if err := e.Close(context.Background()); err != nil {
		t.Fatal(err)
	}
	if got := e.Stats().DroppedOversize; got != 1 {
		t.Fatalf("span-limit drops = %d, want 1", got)
	}
}

func TestPartialSuccessCountsOnlyAcceptedSpansWithoutRetry(t *testing.T) {
	var calls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"partialSuccess":{"rejectedSpans":"1","errorMessage":"one span rejected"}}`)
	}))
	defer server.Close()
	e, err := New(Config{
		Endpoint: server.URL, Retries: 3, Backoff: time.Millisecond,
		MaxBatchBytes: 1 << 20,
	})
	if err != nil {
		t.Fatal(err)
	}
	req := request(t, 1)
	span := req.ResourceSpans[0].ScopeSpans[0].Spans[0]
	req.ResourceSpans[0].ScopeSpans[0].Spans = append(req.ResourceSpans[0].ScopeSpans[0].Spans, span)
	if !e.Submit(req) {
		t.Fatal("request rejected")
	}
	if err := e.Close(context.Background()); err != nil {
		t.Fatal(err)
	}
	stats := e.Stats()
	if calls.Load() != 1 || stats.Attempts != 1 || stats.RetryAttempts != 0 {
		t.Fatalf("partial success was retried: calls=%d stats=%+v", calls.Load(), stats)
	}
	if stats.ExportedSpans != 1 || stats.UpstreamRejectedSpans != 1 {
		t.Fatalf("partial success span counters = %+v", stats)
	}
}

func TestMalformedPartialSuccessIsFailedWithoutRetry(t *testing.T) {
	var calls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		calls.Add(1)
		_, _ = io.WriteString(w, `{"partialSuccess":{"rejectedSpans":"unknown"}}`)
	}))
	defer server.Close()
	e, err := New(Config{Endpoint: server.URL, Retries: 3, Backoff: time.Millisecond, MaxBatchBytes: 1 << 20})
	if err != nil {
		t.Fatal(err)
	}
	if !e.Submit(request(t, 1)) {
		t.Fatal("request rejected")
	}
	if err := e.Close(context.Background()); err != nil {
		t.Fatal(err)
	}
	stats := e.Stats()
	if calls.Load() != 1 || stats.Attempts != 1 || stats.FailedRequests != 1 || stats.ExportedSpans != 0 {
		t.Fatalf("malformed OTLP response was not surfaced as failure: calls=%d stats=%+v", calls.Load(), stats)
	}
}

func request(t *testing.T, n int) otlp.Request {
	t.Helper()
	trace := "00000000000000000000000000000001"
	if n > 1 {
		trace = "0000000000000000000000000000000" + string(rune('0'+n))
	}
	body := []byte(`{"resourceSpans":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"demo"}}]},"scopeSpans":[{"scope":{"name":"test"},"spans":[{"traceId":"` + trace + `","spanId":"000000000000000` + string(rune('0'+n)) + `","name":"span","startTimeUnixNano":"1","endTimeUnixNano":"2","status":{"code":1}}]}]}]}`)
	req, err := otlp.Parse(body)
	if err != nil {
		t.Fatal(err)
	}
	return req
}
