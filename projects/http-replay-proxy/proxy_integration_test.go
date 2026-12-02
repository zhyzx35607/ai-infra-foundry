package replay

import (
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"path/filepath"
	"sync/atomic"
	"testing"
)

func TestCaptureThenOfflineReplay(t *testing.T) {
	var upstreamCalls atomic.Int64
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamCalls.Add(1)
		w.Header().Set("Content-Type", "text/plain")
		w.WriteHeader(http.StatusCreated)
		_, _ = io.WriteString(w, "answer:"+r.URL.Path)
	}))
	defer upstream.Close()
	upstreamURL, err := url.Parse(upstream.URL)
	if err != nil {
		t.Fatal(err)
	}
	store, err := OpenStore(filepath.Join(t.TempDir(), "capture.jsonl"), 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()

	capture, err := NewProxy(Config{Mode: "capture", Upstream: upstreamURL}, store)
	if err != nil {
		t.Fatal(err)
	}
	captureServer := httptest.NewServer(capture)
	req, _ := http.NewRequest(http.MethodGet, captureServer.URL+"/v1/models", nil)
	req.Host = "api.example"
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	body, _ := io.ReadAll(resp.Body)
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusCreated || string(body) != "answer:/v1/models" {
		t.Fatalf("capture response = %d %q", resp.StatusCode, body)
	}
	captureServer.Close()
	if upstreamCalls.Load() != 1 || store.Stats().Records != 1 {
		t.Fatalf("capture calls=%d records=%d", upstreamCalls.Load(), store.Stats().Records)
	}

	replayProxy, err := NewProxy(Config{Mode: "replay"}, store)
	if err != nil {
		t.Fatal(err)
	}
	replayServer := httptest.NewServer(replayProxy)
	defer replayServer.Close()
	req, _ = http.NewRequest(http.MethodGet, replayServer.URL+"/v1/models", nil)
	req.Host = "api.example"
	resp, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	body, _ = io.ReadAll(resp.Body)
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusCreated || string(body) != "answer:/v1/models" {
		t.Fatalf("replay response = %d %q", resp.StatusCode, body)
	}
	if upstreamCalls.Load() != 1 {
		t.Fatalf("replay contacted upstream; calls=%d", upstreamCalls.Load())
	}
	resp, err = http.Get(replayServer.URL + "/missing")
	if err != nil {
		t.Fatal(err)
	}
	body, _ = io.ReadAll(resp.Body)
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusNotFound || upstreamCalls.Load() != 1 {
		t.Fatalf("miss response = %d %q, upstream calls=%d", resp.StatusCode, body, upstreamCalls.Load())
	}
	if replayProxy.Stats().Misses != 1 {
		t.Fatalf("misses = %+v", replayProxy.Stats())
	}
}
