package replay

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestSeededReplayAccountingConcurrencyAndStableFields(t *testing.T) {
	f, err := os.Open("testdata/seeded.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	requests, err := ReadTrace(f, 0, 0, 0)
	if err != nil {
		t.Fatal(err)
	}
	var active, maxActive atomic.Int64
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		n := active.Add(1)
		for {
			old := maxActive.Load()
			if n <= old || maxActive.CompareAndSwap(old, n) {
				break
			}
		}
		time.Sleep(8 * time.Millisecond)
		active.Add(-1)
		if r.Header.Get("X-Replay-ID") == "" {
			http.Error(w, "missing identity", 400)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	}))
	defer server.Close()
	run := func() Summary {
		s, err := Replay(context.Background(), requests, Config{BaseURL: server.URL, Speed: 1, Concurrency: 2})
		if err != nil {
			t.Fatal(err)
		}
		return s
	}
	a, b := run(), run()
	for _, s := range []Summary{a, b} {
		if s.Completed != 4 || s.Requests != 4 || s.Status != 4 || s.MaxInFlight > 2 || s.MaxInFlight < 1 || s.Latency.Count != 4 {
			t.Fatalf("bad accounting/concurrency: %+v", s)
		}
	}
	if a.Requests != b.Requests || a.Completed != b.Completed || a.Status != b.Status || a.Timeouts != b.Timeouts || a.TransportErrors != b.TransportErrors || a.MaxInFlight != b.MaxInFlight || a.Latency.Count != b.Latency.Count {
		t.Fatalf("unstable summary fields: %+v %+v", a, b)
	}
}

func TestReadTraceRejectsLimitsAndInvalidArrival(t *testing.T) {
	if _, err := ReadTrace(strings.NewReader(`{"id":"1","at_ms":0,"method":"GET","path":"/"}`), 3, 1, 10); err == nil {
		t.Fatal("expected file size limit")
	}
	if _, err := ReadTrace(strings.NewReader("{\"id\":\"1\",\"at_ms\":10,\"method\":\"GET\",\"path\":\"/\"}\n{\"id\":\"2\",\"at_ms\":1,\"method\":\"GET\",\"path\":\"/\"}"), 0, 0, 0); err == nil {
		t.Fatal("expected decreasing arrival rejection")
	}
}
