// Package cache implements a transport-independent HTTP cache decision engine.
package cache

import (
	"net/http"
	"strconv"
	"strings"
	"time"
)

const (
	MaxHeaderBytes = 16 << 10
	MaxDirectives  = 128
)

type Request struct {
	Headers http.Header `json:"headers,omitempty"`
	Time    time.Time   `json:"time,omitempty"`
}

type Response struct {
	Status         int         `json:"status"`
	Headers        http.Header `json:"headers,omitempty"`
	RequestTime    time.Time   `json:"request_time,omitempty"`
	ResponseTime   time.Time   `json:"response_time,omitempty"`
	StoredAt       time.Time   `json:"stored_at,omitempty"`
	RequestHeaders http.Header `json:"request_headers,omitempty"`
}

type DecisionKind string

const (
	Reuse      DecisionKind = "reuse"
	Revalidate DecisionKind = "revalidate"
	Fetch      DecisionKind = "fetch"
)

type Reason string

const (
	ReasonFresh          Reason = "fresh"
	ReasonStale          Reason = "stale"
	ReasonNoCache        Reason = "no-cache"
	ReasonNoStore        Reason = "no-store"
	ReasonMustRevalidate Reason = "must-revalidate"
	ReasonVaryMismatch   Reason = "vary-mismatch"
	ReasonUncacheable    Reason = "uncacheable"
	ReasonRequestNoCache Reason = "request-no-cache"
	ReasonMaxStale       Reason = "max-stale"
)

type Result struct {
	Decision       DecisionKind `json:"decision"`
	Reason         Reason       `json:"reason"`
	AgeSeconds     int64        `json:"age_seconds"`
	LifetimeSecs   int64        `json:"freshness_lifetime_seconds"`
	CurrentAgeSecs int64        `json:"current_age_seconds"`
	Validator      string       `json:"validator,omitempty"`
}

type Directives struct {
	Values map[string]string
	Flags  map[string]bool
}

func ParseCacheControl(values []string) Directives {
	d := Directives{Values: make(map[string]string), Flags: make(map[string]bool)}
	count, size := 0, 0
	for _, line := range values {
		for _, part := range strings.Split(line, ",") {
			size += len(part)
			if size > MaxHeaderBytes {
				return d
			}
			count++
			if count > MaxDirectives {
				return d
			}
			name, value, hasValue := strings.Cut(strings.TrimSpace(part), "=")
			name = strings.ToLower(strings.TrimSpace(name))
			if name == "" {
				continue
			}
			value = strings.Trim(strings.TrimSpace(value), `"`)
			if hasValue {
				d.Values[name] = value
			} else {
				d.Flags[name] = true
			}
		}
	}
	return d
}

func (d Directives) Has(name string) bool {
	return d.Flags[strings.ToLower(name)] || d.Values[strings.ToLower(name)] != ""
}

func Evaluate(req Request, resp Response, now time.Time, shared bool) Result {
	r := Result{Decision: Fetch, Reason: ReasonUncacheable}
	if resp.Status < 200 || resp.Status == 206 || resp.Status >= 500 {
		return r
	}
	rh, sh := req.Headers, resp.Headers
	rd := ParseCacheControl(headerValues(rh, "Cache-Control"))
	sd := ParseCacheControl(headerValues(sh, "Cache-Control"))
	if rd.Has("no-store") || sd.Has("no-store") {
		r.Reason = ReasonNoStore
		return r
	}
	if sd.Has("private") && shared {
		return r
	}
	if !cacheableStatus(resp.Status) && !sd.Has("public") && sd.Values["s-maxage"] == "" && sd.Values["max-age"] == "" && headerGet(sh, "Expires") == "" {
		return r
	}
	if !varyMatches(headerGet(sh, "Vary"), resp.RequestHeaders, rh) {
		r.Reason = ReasonVaryMismatch
		return r
	}
	lifetime := freshnessLifetime(sh, sd, shared, now)
	age := correctedAge(resp, now)
	r.LifetimeSecs, r.AgeSeconds, r.CurrentAgeSecs = int64(lifetime/time.Second), int64(age/time.Second), int64(age/time.Second)
	if rd.Has("no-cache") {
		setRevalidation(&r, validator(sh), ReasonRequestNoCache)
		return r
	}
	if sd.Has("no-cache") {
		setRevalidation(&r, validator(sh), ReasonNoCache)
		return r
	}
	minFresh := seconds(rd.Values["min-fresh"])
	if age+minFresh < lifetime {
		r.Decision, r.Reason = Reuse, ReasonFresh
		return r
	}
	staleness := age - lifetime
	maxStale, hasMaxStale := rd.Values["max-stale"]
	if rd.Flags["max-stale"] {
		hasMaxStale = true
	}
	if hasMaxStale && !sd.Has("must-revalidate") && !sd.Has("proxy-revalidate") && (maxStale == "" || staleness <= seconds(maxStale)) {
		r.Decision, r.Reason = Reuse, ReasonMaxStale
		return r
	}
	if sd.Has("must-revalidate") || (shared && sd.Has("proxy-revalidate")) {
		r.Decision, r.Reason = Fetch, ReasonMustRevalidate
		return r
	}
	if v := validator(sh); v != "" {
		setRevalidation(&r, v, ReasonStale)
		return r
	}
	r.Decision, r.Reason = Fetch, ReasonStale
	return r
}

func setRevalidation(result *Result, value string, reason Reason) {
	if value == "" {
		result.Decision, result.Reason = Fetch, reason
		return
	}
	result.Decision, result.Reason, result.Validator = Revalidate, reason, value
}

func cacheableStatus(status int) bool {
	switch status {
	case 200, 203, 204, 300, 301, 308, 404, 405, 410, 414, 501:
		return true
	}
	return false
}

func freshnessLifetime(h http.Header, d Directives, shared bool, now time.Time) time.Duration {
	key := "max-age"
	if shared {
		key = "s-maxage"
		if d.Values[key] == "" {
			key = "max-age"
		}
	}
	if n, ok := parseSeconds(d.Values[key]); ok {
		return time.Duration(n) * time.Second
	}
	if expires := parseHTTPDate(headerGet(h, "Expires")); !expires.IsZero() {
		base := parseHTTPDate(headerGet(h, "Date"))
		if base.IsZero() {
			base = now
		}
		if expires.After(base) {
			return expires.Sub(base)
		}
		return 0
	}
	return 0
}

func correctedAge(resp Response, now time.Time) time.Duration {
	date := parseHTTPDate(headerGet(resp.Headers, "Date"))
	apparent := time.Duration(0)
	if !date.IsZero() && resp.ResponseTime.After(date) {
		apparent = resp.ResponseTime.Sub(date)
	}
	ageValue, _ := parseSeconds(headerGet(resp.Headers, "Age"))
	correctedReceived := time.Duration(ageValue) * time.Second
	if apparent > correctedReceived {
		correctedReceived = apparent
	}
	responseTime := resp.ResponseTime
	if responseTime.IsZero() {
		responseTime = resp.StoredAt
	}
	requestTime := resp.RequestTime
	if requestTime.IsZero() {
		requestTime = resp.StoredAt
	}
	responseDelay := responseTime.Sub(requestTime)
	if responseDelay < 0 {
		responseDelay = 0
	}
	current := correctedReceived + responseDelay
	base := resp.StoredAt
	if base.IsZero() {
		base = responseTime
	}
	resident := now.Sub(base)
	if resident > 0 {
		current += resident
	}
	return current
}

func validator(h http.Header) string {
	if etag := headerGet(h, "ETag"); etag != "" {
		return "If-None-Match: " + etag
	}
	if date := headerGet(h, "Last-Modified"); date != "" {
		return "If-Modified-Since: " + date
	}
	return ""
}

func varyMatches(vary string, stored, current http.Header) bool {
	for _, field := range strings.Split(vary, ",") {
		field = strings.TrimSpace(field)
		if field == "" {
			continue
		}
		if field == "*" {
			return false
		}
		if len(field) > 256 {
			return false
		}
		if strings.Join(headerValues(stored, field), "\x00") != strings.Join(headerValues(current, field), "\x00") {
			return false
		}
	}
	return true
}

func headerGet(h http.Header, name string) string {
	values := headerValues(h, name)
	if len(values) == 0 {
		return ""
	}
	return values[0]
}

func headerValues(h http.Header, name string) []string {
	for key, values := range h {
		if strings.EqualFold(key, name) {
			return values
		}
	}
	return nil
}

func parseSeconds(s string) (int64, bool) {
	n, err := strconv.ParseInt(strings.TrimSpace(s), 10, 64)
	if err != nil || n < 0 {
		return 0, false
	}
	return n, true
}

func seconds(s string) time.Duration {
	n, ok := parseSeconds(s)
	if !ok {
		return 0
	}
	return time.Duration(n) * time.Second
}

func parseHTTPDate(s string) time.Time {
	if s == "" || len(s) > 128 {
		return time.Time{}
	}
	for _, layout := range []string{http.TimeFormat, time.RFC850, "Mon Jan _2 15:04:05 2006"} {
		if t, err := time.Parse(layout, s); err == nil {
			return t
		}
	}
	return time.Time{}
}
