package replay

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestSeededVirtualReplayBoundsOrderAndStableReport(t *testing.T) {
	var active, peak atomic.Int32
	var paths []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		n := active.Add(1)
		for {
			old := peak.Load()
			if n <= old || peak.CompareAndSwap(old, n) {
				break
			}
		}
		time.Sleep(8 * time.Millisecond)
		paths = append(paths, r.URL.Path)
		w.Header().Set("Date", "variable")
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte("ok"))
		active.Add(-1)
	}))
	defer srv.Close()
	f, err := os.Open("fixtures/seeded.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	events, err := ReadEvents(f, DefaultMaxBodyBytes)
	_ = f.Close()
	if err != nil {
		t.Fatal(err)
	}
	for i := range events {
		events[i].Expected = &ExpectedResponse{Status: 200, Headers: http.Header{"Date": []string{"old"}}, Body: "b2s="}
	}
	first, err := Replay(context.Background(), events, Options{Target: srv.URL, Concurrency: 2, VirtualTime: true, IgnoreHeaders: []string{"Date"}})
	if err != nil {
		t.Fatal(err)
	}
	if peak.Load() > 2 || peak.Load() < 2 {
		t.Fatalf("peak concurrency = %d, want exactly 2", peak.Load())
	}
	if !reflect.DeepEqual(paths, []string{"/first", "/second", "/third"}) {
		t.Fatalf("request order: %v", paths)
	}
	for _, r := range first.Results {
		if r.Comparison == nil || !r.Comparison.StatusMatch || !r.Comparison.BodyMatch {
			t.Fatalf("unexpected comparison: %+v; details=%+v", r, r.Comparison)
		}
	}
	paths = nil
	second, err := Replay(context.Background(), events, Options{Target: srv.URL, Concurrency: 2, VirtualTime: true, IgnoreHeaders: []string{"Date"}})
	if err != nil {
		t.Fatal(err)
	}
	for i := range first.Results {
		first.Results[i].Latency = 0
		second.Results[i].Latency = 0
		first.Results[i].Comparison.Latency = 0
		second.Results[i].Comparison.Latency = 0
	}
	a, _ := json.Marshal(first)
	b, _ := json.Marshal(second)
	if string(a) != string(b) {
		t.Fatalf("summary not stable after excluding measured latency:\n%s\n%s", a, b)
	}
}

func TestWriteTraceRedactsAndBoundsBody(t *testing.T) {
	var out bytes.Buffer
	err := WriteTrace(&out, []Request{{ID: "a", Method: "POST", Path: "/", Headers: http.Header{"Authorization": []string{"secret"}}, Body: "YWJj"}}, 2)
	if err == nil {
		t.Fatal("oversize body accepted")
	}
	err = WriteTrace(&out, []Request{{ID: "a", Method: "POST", Path: "/", Headers: http.Header{"Authorization": []string{"secret"}}}}, 10)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(out.String(), "secret") || !strings.Contains(out.String(), "[REDACTED]") {
		t.Fatalf("redaction failed: %s", out.String())
	}
}
