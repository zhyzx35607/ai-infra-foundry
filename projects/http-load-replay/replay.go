package replay

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"sort"
	"strings"
	"sync"
	"time"
)

const (
	DefaultMaxTraceBytes = 16 << 20
	DefaultMaxRequests   = 100_000
	DefaultMaxBodyBytes  = 1 << 20
)

var ErrTraceLimit = errors.New("trace exceeds configured limit")

type Request struct {
	ID          string            `json:"id"`
	At          time.Duration     `json:"-"`
	After       string            `json:"after,omitempty"`
	Method      string            `json:"method"`
	Path        string            `json:"path"`
	Headers     map[string]string `json:"headers,omitempty"`
	Body        string            `json:"body,omitempty"`
	Timeout     time.Duration     `json:"-"`
	TimeoutText string            `json:"timeout,omitempty"`
}

type wireRequest struct {
	ID        string            `json:"id"`
	AtMS      int64             `json:"at_ms"`
	AfterMS   int64             `json:"after_ms,omitempty"`
	Method    string            `json:"method"`
	Path      string            `json:"path"`
	Headers   map[string]string `json:"headers,omitempty"`
	Body      string            `json:"body,omitempty"`
	TimeoutMS int64             `json:"timeout_ms,omitempty"`
	Timeout   string            `json:"timeout,omitempty"`
}

// ReadTrace consumes JSONL under strict file, line, request-count, and body bounds.
// at_ms is the absolute offset from replay start, while after_ms adds to the prior arrival.
func ReadTrace(r io.Reader, maxBytes, maxRequests, maxBodyBytes int) ([]Request, error) {
	if maxBytes <= 0 {
		maxBytes = DefaultMaxTraceBytes
	}
	if maxRequests <= 0 {
		maxRequests = DefaultMaxRequests
	}
	if maxBodyBytes <= 0 {
		maxBodyBytes = DefaultMaxBodyBytes
	}
	limited := &io.LimitedReader{R: r, N: int64(maxBytes) + 1}
	scanner := bufio.NewScanner(limited)
	scanner.Buffer(make([]byte, 64<<10), maxBodyBytes+(64<<10))
	requests := make([]Request, 0)
	var last time.Duration
	for scanner.Scan() {
		line := bytes.TrimSpace(scanner.Bytes())
		if len(line) == 0 {
			continue
		}
		if len(requests) >= maxRequests {
			return nil, ErrTraceLimit
		}
		var w wireRequest
		dec := json.NewDecoder(bytes.NewReader(line))
		dec.DisallowUnknownFields()
		if err := dec.Decode(&w); err != nil {
			return nil, fmt.Errorf("trace line %d: %w", len(requests)+1, err)
		}
		if w.ID == "" || w.Method == "" || w.Path == "" {
			return nil, fmt.Errorf("trace line %d: id, method, and path are required", len(requests)+1)
		}
		if len(w.Body) > maxBodyBytes {
			return nil, fmt.Errorf("trace line %d: body exceeds limit", len(requests)+1)
		}
		if strings.ContainsAny(w.Path, "\r\n") {
			return nil, fmt.Errorf("trace line %d: invalid path", len(requests)+1)
		}
		at := time.Duration(w.AtMS) * time.Millisecond
		if w.AfterMS > 0 {
			at = last + time.Duration(w.AfterMS)*time.Millisecond
		}
		if w.AtMS < 0 || w.AfterMS < 0 || at < last {
			return nil, fmt.Errorf("trace line %d: arrivals must be nondecreasing", len(requests)+1)
		}
		timeout := time.Duration(w.TimeoutMS) * time.Millisecond
		if w.Timeout != "" {
			d, err := time.ParseDuration(w.Timeout)
			if err != nil || d <= 0 {
				return nil, fmt.Errorf("trace line %d: invalid timeout", len(requests)+1)
			}
			timeout = d
		}
		if w.TimeoutMS < 0 {
			return nil, fmt.Errorf("trace line %d: invalid timeout", len(requests)+1)
		}
		requests = append(requests, Request{ID: w.ID, At: at, After: "", Method: strings.ToUpper(w.Method), Path: w.Path, Headers: w.Headers, Body: w.Body, Timeout: timeout, TimeoutText: w.Timeout})
		last = at
	}
	if err := scanner.Err(); err != nil {
		if errors.Is(err, bufio.ErrTooLong) {
			return nil, ErrTraceLimit
		}
		return nil, err
	}
	if limited.N == 0 {
		return nil, ErrTraceLimit
	}
	return requests, nil
}

type Config struct {
	BaseURL     string
	Speed       float64
	Concurrency int
	Client      *http.Client
	MaxInFlight int
}
type Result struct {
	ID         string        `json:"id"`
	StartedAt  time.Duration `json:"started_ns"`
	Latency    time.Duration `json:"latency_ns"`
	StatusCode int           `json:"status_code,omitempty"`
	Class      string        `json:"class"`
	Error      string        `json:"error,omitempty"`
}
type Summary struct {
	Requests        int            `json:"requests"`
	Completed       int            `json:"completed"`
	Status          int            `json:"status"`
	Timeouts        int            `json:"timeouts"`
	TransportErrors int            `json:"transport_errors"`
	Canceled        int            `json:"canceled"`
	Throughput      float64        `json:"throughput_rps"`
	MaxInFlight     int            `json:"max_in_flight"`
	Latency         LatencySummary `json:"latency"`
	Results         []Result       `json:"results,omitempty"`
}
type LatencySummary struct {
	Count     int           `json:"count"`
	Min       time.Duration `json:"min_ns"`
	Mean      time.Duration `json:"mean_ns"`
	P50       time.Duration `json:"p50_ns"`
	P90       time.Duration `json:"p90_ns"`
	P95       time.Duration `json:"p95_ns"`
	P99       time.Duration `json:"p99_ns"`
	Max       time.Duration `json:"max_ns"`
	Histogram []Bucket      `json:"histogram_ns"`
}
type Bucket struct {
	Upper time.Duration `json:"upper"`
	Count int           `json:"count"`
}

func Replay(ctx context.Context, requests []Request, cfg Config) (Summary, error) {
	if cfg.BaseURL == "" {
		return Summary{}, errors.New("base URL is required")
	}
	if cfg.Speed <= 0 {
		cfg.Speed = 1
	}
	if cfg.Concurrency <= 0 {
		cfg.Concurrency = 1
	}
	if cfg.MaxInFlight <= 0 {
		cfg.MaxInFlight = cfg.Concurrency
	}
	client := cfg.Client
	if client == nil {
		client = &http.Client{}
	}
	ordered := append([]Request(nil), requests...)
	sort.SliceStable(ordered, func(i, j int) bool { return ordered[i].At < ordered[j].At })
	for i, r := range ordered {
		if r.At < 0 || (i > 0 && r.At < ordered[i-1].At) {
			return Summary{}, errors.New("request arrivals must be nondecreasing")
		}
	}
	start := time.Now()
	sem := make(chan struct{}, cfg.Concurrency)
	done := make(chan Result, len(ordered))
	var wg sync.WaitGroup
	maxIn := 0
	var inMu sync.Mutex
	active := 0
	for _, r := range ordered {
		delay := time.Duration(float64(r.At) / cfg.Speed)
		timer := time.NewTimer(time.Until(start.Add(delay)))
		select {
		case <-ctx.Done():
			timer.Stop()
			goto scheduled
		case <-timer.C:
		}
		select {
		case sem <- struct{}{}:
		case <-ctx.Done():
			goto scheduled
		}
		wg.Add(1)
		inMu.Lock()
		active++
		if active > maxIn {
			maxIn = active
		}
		inMu.Unlock()
		go func(req Request) {
			defer wg.Done()
			defer func() { <-sem; inMu.Lock(); active--; inMu.Unlock() }()
			began := time.Now()
			result := Result{ID: req.ID, StartedAt: began.Sub(start)}
			rctx := ctx
			cancel := func() {}
			if req.Timeout > 0 {
				rctx, cancel = context.WithTimeout(ctx, req.Timeout)
			}
			defer cancel()
			body := strings.NewReader(req.Body)
			hreq, err := http.NewRequestWithContext(rctx, req.Method, strings.TrimRight(cfg.BaseURL, "/")+req.Path, body)
			if err == nil {
				for k, v := range req.Headers {
					hreq.Header.Set(k, v)
				}
				hreq.Header.Set("X-Replay-ID", req.ID)
				var resp *http.Response
				resp, err = client.Do(hreq)
				if err == nil {
					result.StatusCode = resp.StatusCode
					_, _ = io.Copy(io.Discard, resp.Body)
					_ = resp.Body.Close()
					result.Class = "status"
				}
			}
			result.Latency = time.Since(began)
			if err != nil {
				result.Error = err.Error()
				if errors.Is(rctx.Err(), context.DeadlineExceeded) {
					result.Class = "timeout"
				} else if errors.Is(rctx.Err(), context.Canceled) {
					result.Class = "canceled"
				} else {
					result.Class = "transport_error"
				}
			}
			done <- result
		}(r)
	}
scheduled:
	wg.Wait()
	close(done)
	summary := Summary{Requests: len(ordered), MaxInFlight: maxIn}
	latencies := make([]time.Duration, 0, len(ordered))
	results := make([]Result, 0, len(ordered))
	for r := range done {
		results = append(results, r)
		summary.Completed++
		switch r.Class {
		case "status":
			summary.Status++
		case "timeout":
			summary.Timeouts++
		case "canceled":
			summary.Canceled++
		default:
			summary.TransportErrors++
		}
		latencies = append(latencies, r.Latency)
	}
	sort.Slice(results, func(i, j int) bool {
		if results[i].StartedAt == results[j].StartedAt {
			return results[i].ID < results[j].ID
		}
		return results[i].StartedAt < results[j].StartedAt
	})
	elapsed := time.Since(start).Seconds()
	if elapsed > 0 {
		summary.Throughput = float64(summary.Completed) / elapsed
	}
	summary.Results = results
	summary.Latency = latencyStats(latencies)
	if err := ctx.Err(); err != nil {
		return summary, err
	}
	return summary, nil
}

func latencyStats(values []time.Duration) LatencySummary {
	s := LatencySummary{Count: len(values)}
	if len(values) == 0 {
		return s
	}
	sort.Slice(values, func(i, j int) bool { return values[i] < values[j] })
	s.Min = values[0]
	s.Max = values[len(values)-1]
	var total time.Duration
	for _, v := range values {
		total += v
	}
	s.Mean = total / time.Duration(len(values))
	percentile := func(p float64) time.Duration { i := int(float64(len(values)-1)*p + 0.999999); return values[i] }
	s.P50 = percentile(.50)
	s.P90 = percentile(.90)
	s.P95 = percentile(.95)
	s.P99 = percentile(.99)
	bounds := []time.Duration{time.Millisecond, 5 * time.Millisecond, 10 * time.Millisecond, 25 * time.Millisecond, 50 * time.Millisecond, 100 * time.Millisecond, 250 * time.Millisecond, 500 * time.Millisecond, time.Second, 5 * time.Second}
	counts := make([]int, len(bounds)+1)
	for _, v := range values {
		i := sort.Search(len(bounds), func(i int) bool { return v <= bounds[i] })
		counts[i]++
	}
	for i, n := range counts {
		if i < len(bounds) {
			s.Histogram = append(s.Histogram, Bucket{bounds[i], n})
		} else {
			s.Histogram = append(s.Histogram, Bucket{time.Duration(1<<63 - 1), n})
		}
	}
	return s
}
