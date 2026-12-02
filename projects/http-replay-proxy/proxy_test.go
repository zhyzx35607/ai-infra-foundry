package replay

import (
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"testing"
)

type testStore struct{ records []Interaction }

func (s *testStore) Append(r Interaction) error { s.records = append(s.records, r); return nil }
func (s *testStore) Records() []Interaction     { return append([]Interaction(nil), s.records...) }
func (s *testStore) Find(key string) (Interaction, bool) {
	for _, r := range s.records {
		if r.Key == key {
			return r, true
		}
	}
	return Interaction{}, false
}

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestCaptureThenReplayAndMissNeverCallsTransport(t *testing.T) {
	s := &testStore{}
	upstream, _ := url.Parse("http://upstream.invalid/api")
	capture, err := NewProxy(Config{Mode: "capture", Upstream: upstream, Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
		if r.URL.Path != "/api/chat" {
			t.Fatalf("upstream path = %q", r.URL.Path)
		}
		return &http.Response{StatusCode: 201, Header: http.Header{"Content-Type": {"application/json"}}, Body: io.NopCloser(strings.NewReader(`{"ok":true}`))}, nil
	})}, s)
	if err != nil {
		t.Fatal(err)
	}
	captureReq := httptest.NewRequest(http.MethodPost, "http://service.invalid/chat", strings.NewReader(`{"prompt":"hello"}`))
	captureRes := httptest.NewRecorder()
	capture.ServeHTTP(captureRes, captureReq)
	if captureRes.Code != 201 || len(s.records) != 1 {
		t.Fatalf("capture status=%d records=%d", captureRes.Code, len(s.records))
	}
	replayCalls := 0
	replay, err := NewProxy(Config{Mode: "replay", Upstream: upstream, Transport: roundTripFunc(func(*http.Request) (*http.Response, error) { replayCalls++; return nil, nil })}, s)
	if err != nil {
		t.Fatal(err)
	}
	replayReq := httptest.NewRequest(http.MethodPost, "http://service.invalid/chat", strings.NewReader(`{"prompt":"hello"}`))
	replayRes := httptest.NewRecorder()
	replay.ServeHTTP(replayRes, replayReq)
	if replayRes.Code != 201 || replayRes.Body.String() != `{"ok":true}` || replayCalls != 0 {
		t.Fatalf("replay status=%d body=%q transport calls=%d", replayRes.Code, replayRes.Body.String(), replayCalls)
	}

	missReq := httptest.NewRequest(http.MethodGet, "http://service.invalid/other", nil)
	missRes := httptest.NewRecorder()
	replay.ServeHTTP(missRes, missReq)
	if missRes.Code != http.StatusNotFound || !strings.Contains(missRes.Body.String(), "replay_miss") || replayCalls != 0 {
		t.Fatalf("miss status=%d body=%q transport calls=%d", missRes.Code, missRes.Body.String(), replayCalls)
	}
}

func TestRequestBodyLimitReturns413(t *testing.T) {
	proxy, err := NewProxy(Config{Mode: "replay", MaxBodyBytes: 3}, &testStore{})
	if err != nil {
		t.Fatal(err)
	}
	req := httptest.NewRequest(http.MethodPost, "http://service.invalid/", strings.NewReader("four"))
	res := httptest.NewRecorder()
	proxy.ServeHTTP(res, req)
	if res.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("status=%d", res.Code)
	}
}
