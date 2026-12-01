package replay

import (
	"context"
	"encoding/base64"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"
)

type ExpectedResponse struct {
	Status  int         `json:"status"`
	Headers http.Header `json:"headers,omitempty"`
	Body    string      `json:"body_base64,omitempty"`
}

func (r ExpectedResponse) body() ([]byte, error) {
	if r.Body == "" {
		return nil, nil
	}
	return base64.StdEncoding.DecodeString(r.Body)
}

type Event struct {
	Request  Request           `json:"request"`
	Expected *ExpectedResponse `json:"expected,omitempty"`
}
type Options struct {
	Target            string
	Concurrency       int
	RequestsPerSecond float64
	VirtualTime       bool
	MaxRequests       int
	Timeout           time.Duration
	IgnoreHeaders     []string
	Client            *http.Client
}
type Result struct {
	ID            string        `json:"id"`
	Index         int           `json:"index"`
	StartedOffset time.Duration `json:"started_offset_ns"`
	Latency       time.Duration `json:"latency_ns"`
	Status        int           `json:"status"`
	Bytes         int           `json:"bytes"`
	Comparison    *Comparison   `json:"comparison,omitempty"`
	Error         string        `json:"error,omitempty"`
}
type Report struct {
	Version     int      `json:"version"`
	Target      string   `json:"target"`
	VirtualTime bool     `json:"virtual_time"`
	Total       int      `json:"total"`
	Succeeded   int      `json:"succeeded"`
	Failed      int      `json:"failed"`
	Results     []Result `json:"results"`
}

type outcome struct{ result Result }

// Replay preserves trace dispatch order. In virtual-time mode offsets control dispatch without wall-clock waits.
func Replay(ctx context.Context, events []Event, opts Options) (Report, error) {
	if opts.Target == "" {
		return Report{}, fmt.Errorf("target URL is required")
	}
	base, err := url.Parse(opts.Target)
	if err != nil || base.Scheme == "" || base.Host == "" {
		return Report{}, fmt.Errorf("invalid target URL %q", opts.Target)
	}
	if opts.Concurrency <= 0 {
		opts.Concurrency = 1
	}
	if opts.MaxRequests <= 0 {
		opts.MaxRequests = len(events)
	}
	if opts.Timeout <= 0 {
		opts.Timeout = 30 * time.Second
	}
	if opts.Client == nil {
		opts.Client = &http.Client{Timeout: opts.Timeout}
	}
	if opts.RequestsPerSecond < 0 {
		return Report{}, fmt.Errorf("rate must be non-negative")
	}
	n := len(events)
	if n > opts.MaxRequests {
		n = opts.MaxRequests
	}
	if n == 0 {
		return Report{}, fmt.Errorf("no requests to replay")
	}
	report := Report{Version: 1, Target: opts.Target, VirtualTime: opts.VirtualTime, Total: n, Results: make([]Result, n)}
	sem := make(chan struct{}, opts.Concurrency)
	outcomes := make(chan outcome, n)
	var wg sync.WaitGroup
	start := time.Now()
	var nextAllowed time.Time
	for i := 0; i < n; i++ {
		if err := ctx.Err(); err != nil {
			break
		}
		e := events[i]
		if !opts.VirtualTime {
			due := start.Add(e.Request.Offset)
			if err := sleepUntil(ctx, due); err != nil {
				break
			}
		}
		if opts.RequestsPerSecond > 0 {
			now := time.Now()
			if nextAllowed.After(now) {
				if err := sleepUntil(ctx, nextAllowed); err != nil {
					break
				}
			}
			slot := time.Now()
			if nextAllowed.Before(slot) {
				nextAllowed = slot
			}
			nextAllowed = nextAllowed.Add(time.Duration(float64(time.Second) / opts.RequestsPerSecond))
		}
		select {
		case sem <- struct{}{}:
		case <-ctx.Done():
			break
		}
		if ctx.Err() != nil {
			break
		}
		wg.Add(1)
		go func(idx int, ev Event) {
			defer wg.Done()
			defer func() { <-sem }()
			outcomes <- outcome{doRequest(ctx, base, opts, idx, ev)}
		}(i, e)
	}
	wg.Wait()
	close(outcomes)
	for o := range outcomes {
		report.Results[o.result.Index] = o.result
	}
	// Preserve trace order and explicitly mark undispatched requests after cancellation.
	for i := 0; i < n; i++ {
		if report.Results[i].ID == "" {
			report.Results[i] = Result{Index: i, ID: events[i].Request.ID, Error: "cancelled before dispatch"}
		}
	}
	for _, r := range report.Results {
		if r.Error == "" && r.Status > 0 {
			report.Succeeded++
		} else {
			report.Failed++
		}
	}
	return report, nil
}

func doRequest(ctx context.Context, base *url.URL, opts Options, i int, ev Event) Result {
	r := Result{ID: ev.Request.ID, Index: i, StartedOffset: ev.Request.Offset}
	started := time.Now()
	body, err := ev.Request.body()
	if err != nil {
		r.Error = err.Error()
		return r
	}
	u := *base
	ref, err := url.Parse(ev.Request.Path)
	if err != nil {
		r.Error = err.Error()
		return r
	}
	u.Path = strings.TrimRight(base.Path, "/") + ref.Path
	u.RawQuery = ref.RawQuery
	req, err := http.NewRequestWithContext(ctx, ev.Request.Method, u.String(), strings.NewReader(string(body)))
	if err != nil {
		r.Error = err.Error()
		return r
	}
	req.Header = cloneHeader(ev.Request.Headers)
	resp, err := opts.Client.Do(req)
	r.Latency = time.Since(started)
	if err != nil {
		r.Error = err.Error()
		return r
	}
	defer resp.Body.Close()
	limit := DefaultMaxBodyBytes + 1
	actual, err := io.ReadAll(io.LimitReader(resp.Body, limit))
	if err != nil {
		r.Error = err.Error()
		return r
	}
	if int64(len(actual)) >= limit {
		r.Error = "response body exceeds limit"
		return r
	}
	r.Status = resp.StatusCode
	r.Bytes = len(actual)
	if ev.Expected != nil {
		expected, err := ev.Expected.body()
		if err != nil {
			r.Error = err.Error()
			return r
		}
		r.ComparisonPtr(Compare(ev.Expected.Status, ev.Expected.Headers, expected, resp.StatusCode, resp.Header, actual, r.Latency, opts.IgnoreHeaders))
	}
	return r
}
func (r *Result) ComparisonPtr(c Comparison) { r.Comparison = &c }
func sleepUntil(ctx context.Context, t time.Time) error {
	d := time.Until(t)
	if d <= 0 {
		return nil
	}
	timer := time.NewTimer(d)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}
