package cache

import (
	"net/http"
	"testing"
	"time"
)

func TestDecisionBoundariesAndValidators(t *testing.T) {
	now := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	base := Response{Status: 200, Headers: http.Header{"Cache-Control": {"max-age=60"}, "ETag": {`"v1"`}, "Last-Modified": {"Thu, 01 Jan 2026 00:00:00 GMT"}}, RequestTime: now, ResponseTime: now, StoredAt: now}
	if got := Evaluate(Request{}, base, now.Add(30*time.Second), false); got.Decision != Reuse || got.CurrentAgeSecs != 30 {
		t.Fatalf("fresh decision: %+v", got)
	}
	if got := Evaluate(Request{}, base, now.Add(90*time.Second), false); got.Decision != Revalidate || got.Validator != `If-None-Match: "v1"` {
		t.Fatalf("stale decision: %+v", got)
	}
}

func TestAgeVaryAndNoStore(t *testing.T) {
	now := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	resp := Response{Status: 200, Headers: http.Header{"Cache-Control": {"max-age=60"}, "Age": {"20"}, "Vary": {"Accept-Language"}}, RequestTime: now, ResponseTime: now, StoredAt: now, RequestHeaders: http.Header{"Accept-Language": {"en"}}}
	got := Evaluate(Request{Headers: http.Header{"Accept-Language": {"fr"}}}, resp, now.Add(5*time.Second), false)
	if got.Decision != Fetch || got.Reason != ReasonVaryMismatch {
		t.Fatalf("vary: %+v", got)
	}
	resp.Headers.Set("Cache-Control", "no-store")
	got = Evaluate(Request{}, resp, now, false)
	if got.Decision != Fetch || got.Reason != ReasonNoStore {
		t.Fatalf("no-store: %+v", got)
	}
}

func TestSharedFreshnessAndDirectiveBounds(t *testing.T) {
	now := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	resp := Response{Status: 200, Headers: http.Header{"Cache-Control": {"max-age=100, s-maxage=5"}}, RequestTime: now, ResponseTime: now, StoredAt: now}
	if got := Evaluate(Request{}, resp, now.Add(10*time.Second), true); got.Decision != Fetch {
		t.Fatalf("shared max-age precedence: %+v", got)
	}
	d := ParseCacheControl([]string{"max-age=7," + string(make([]byte, MaxHeaderBytes))})
	if n, ok := parseSeconds(d.Values["max-age"]); !ok || n != 7 {
		t.Fatalf("bounded parse lost preceding directive: %#v", d)
	}
}

func TestRevalidationRequiresValidatorAndHonorsMaxStaleFlag(t *testing.T) {
	now := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	resp := Response{Status: 200, Headers: http.Header{"Cache-Control": {"max-age=1"}}, RequestTime: now, ResponseTime: now, StoredAt: now}
	if got := Evaluate(Request{Headers: http.Header{"Cache-Control": {"no-cache"}}}, resp, now, false); got.Decision != Fetch {
		t.Fatalf("no-cache without validator: %+v", got)
	}
	if got := Evaluate(Request{Headers: http.Header{"Cache-Control": {"max-stale"}}}, resp, now.Add(10*time.Second), false); got.Decision != Reuse {
		t.Fatalf("unbounded max-stale: %+v", got)
	}
}
