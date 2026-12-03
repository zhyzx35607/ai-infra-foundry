// Package exporter sends sampled OTLP requests to an upstream collector.
// Its queue and each HTTP batch are bounded; a successful Submit only means
// the request entered volatile memory, not that it will survive a process loss.
package exporter

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"

	"otlp-tail-sampling-gateway/internal/otlp"
)

var (
	ErrInvalidConfig = errors.New("invalid exporter configuration")
	ErrClosed        = errors.New("exporter is closed")
)

// Config bounds both queued wire data and the size of each upstream batch.
// QueueBytes and MaxBatchBytes refer to serialized OTLP JSON payload bytes.
type Config struct {
	Endpoint         string
	QueueCapacity    int
	QueueBytes       int64
	MaxBatchRequests int
	MaxBatchTraces   int
	MaxBatchSpans    int
	MaxBatchBytes    int64
	Timeout          time.Duration
	Retries          int
	Backoff          time.Duration
	HTTPClient       *http.Client
}

// Stats contains process-local counters. Exported spans exclude those the
// upstream reports as rejected; acceptance does not imply durable storage.
type Stats struct {
	SubmittedRequests     uint64
	AcceptedRequests      uint64
	ExportedRequests      uint64
	ExportedTraces        uint64
	ExportedSpans         uint64
	UpstreamRejectedSpans uint64
	FailedBatches         uint64
	FailedRequests        uint64
	FailedTraces          uint64
	FailedSpans           uint64
	Attempts              uint64
	RetryAttempts         uint64
	DroppedOverload       uint64
	DroppedOversize       uint64
	DroppedInvalid        uint64
	DroppedShutdown       uint64
	QueuedRequests        int
	QueuedBytes           int64
	InFlightBatches       int
	Closed                bool
}

type queuedRequest struct {
	json   []byte
	bytes  int64
	traces int
	spans  int
}

type Exporter struct {
	cfg    Config
	client *http.Client

	mu        sync.Mutex
	cond      *sync.Cond
	queue     []queuedRequest
	queueSize int64
	closing   bool
	aborted   bool
	stats     Stats
	closeErr  error
	done      chan struct{}
	cancel    context.CancelFunc
}

// New starts one ordered worker. A single worker preserves queue order and
// keeps concurrent upstream batches within the configured bound.
func New(cfg Config) (*Exporter, error) {
	endpoint, err := url.Parse(cfg.Endpoint)
	if err != nil || endpoint == nil || (endpoint.Scheme != "http" && endpoint.Scheme != "https") || endpoint.Host == "" {
		return nil, fmt.Errorf("%w: endpoint must be an absolute http(s) URL", ErrInvalidConfig)
	}
	if cfg.QueueCapacity <= 0 {
		cfg.QueueCapacity = 256
	}
	if cfg.QueueBytes <= 0 {
		cfg.QueueBytes = 16 << 20
	}
	if cfg.MaxBatchRequests <= 0 {
		cfg.MaxBatchRequests = 64
	}
	if cfg.MaxBatchTraces <= 0 {
		cfg.MaxBatchTraces = 1024
	}
	if cfg.MaxBatchSpans <= 0 {
		cfg.MaxBatchSpans = 10000
	}
	if cfg.MaxBatchBytes <= 0 {
		cfg.MaxBatchBytes = 4 << 20
	}
	if cfg.Timeout <= 0 {
		cfg.Timeout = 5 * time.Second
	}
	if cfg.Retries < 0 {
		return nil, fmt.Errorf("%w: retries cannot be negative", ErrInvalidConfig)
	}
	if cfg.Backoff <= 0 {
		cfg.Backoff = 50 * time.Millisecond
	}
	if cfg.QueueBytes < cfg.MaxBatchBytes {
		// A queue smaller than one permitted batch is valid and can intentionally
		// shed early, so only the per-item check below controls admission.
	}
	client := cfg.HTTPClient
	if client == nil {
		client = &http.Client{}
	}
	workerCtx, cancel := context.WithCancel(context.Background())
	e := &Exporter{cfg: cfg, client: client, done: make(chan struct{}), cancel: cancel}
	e.cond = sync.NewCond(&e.mu)
	go e.run(workerCtx)
	return e, nil
}

// Submit copies a request into bounded volatile memory without waiting for
// upstream I/O. False means the request was invalid, too large, overloaded,
// or submitted after shutdown began. Callers must treat it as dropped.
func (e *Exporter) Submit(req otlp.Request) bool {
	encoded, err := json.Marshal(req)
	e.mu.Lock()
	defer e.mu.Unlock()
	e.stats.SubmittedRequests++
	if err != nil || len(req.ResourceSpans) == 0 {
		e.stats.DroppedInvalid++
		return false
	}
	traces := countTraces(req)
	spans := countSpans(req)
	if int64(len(encoded)) > e.cfg.MaxBatchBytes || int64(len(encoded)) > e.cfg.QueueBytes || traces > e.cfg.MaxBatchTraces || spans > e.cfg.MaxBatchSpans {
		e.stats.DroppedOversize++
		return false
	}
	item := queuedRequest{
		json:   append([]byte(nil), encoded...),
		bytes:  int64(len(encoded)),
		traces: traces,
		spans:  spans,
	}
	if e.closing {
		e.stats.DroppedShutdown++
		return false
	}
	if len(e.queue) >= e.cfg.QueueCapacity || e.queueSize+item.bytes > e.cfg.QueueBytes {
		e.stats.DroppedOverload++
		return false
	}
	e.queue = append(e.queue, item)
	e.queueSize += item.bytes
	e.stats.AcceptedRequests++
	e.stats.QueuedRequests = len(e.queue)
	e.stats.QueuedBytes = e.queueSize
	e.cond.Signal()
	return true
}

// Close stops admission and drains queued work. If ctx expires, active work is
// canceled and queued/in-flight requests that cannot be confirmed are counted
// as shutdown drops. The caller can inspect Stats for those volatile outcomes.
func (e *Exporter) Close(ctx context.Context) error {
	if ctx == nil {
		ctx = context.Background()
	}
	e.mu.Lock()
	e.closing = true
	e.stats.Closed = true
	e.cond.Broadcast()
	done := e.done
	e.mu.Unlock()

	select {
	case <-done:
		e.mu.Lock()
		err := e.closeErr
		e.mu.Unlock()
		return err
	case <-ctx.Done():
		e.abortPending()
		return ctx.Err()
	}
}

func (e *Exporter) abortPending() {
	e.mu.Lock()
	if !e.aborted {
		e.aborted = true
		e.stats.DroppedShutdown += uint64(len(e.queue))
		e.queue = nil
		e.queueSize = 0
		e.stats.QueuedRequests = 0
		e.stats.QueuedBytes = 0
	}
	e.cancel()
	e.cond.Broadcast()
	e.mu.Unlock()
}

// Stats returns a consistent snapshot of counters and current queue residency.
func (e *Exporter) Stats() Stats {
	e.mu.Lock()
	defer e.mu.Unlock()
	return e.stats
}

func (e *Exporter) run(ctx context.Context) {
	defer close(e.done)
	defer e.cancel()
	for {
		e.mu.Lock()
		for len(e.queue) == 0 && !e.closing && !e.aborted {
			e.cond.Wait()
		}
		if e.aborted || (len(e.queue) == 0 && e.closing) {
			e.mu.Unlock()
			return
		}
		batch, payload, traces, spans := e.takeBatchLocked()
		e.stats.InFlightBatches++
		e.mu.Unlock()

		rejectedSpans, err := e.sendWithRetry(ctx, payload, spans)
		e.mu.Lock()
		e.stats.InFlightBatches--
		if err == nil {
			e.stats.ExportedRequests += uint64(len(batch))
			e.stats.ExportedTraces += uint64(traces)
			e.stats.ExportedSpans += uint64(spans - int(rejectedSpans))
			e.stats.UpstreamRejectedSpans += rejectedSpans
		} else if ctx.Err() != nil {
			e.stats.DroppedShutdown += uint64(len(batch))
		} else {
			e.stats.FailedBatches++
			e.stats.FailedRequests += uint64(len(batch))
			e.stats.FailedTraces += uint64(traces)
			e.stats.FailedSpans += uint64(spans)
		}
		e.mu.Unlock()
	}
}

func (e *Exporter) takeBatchLocked() ([]queuedRequest, []byte, int, int) {
	var batch []queuedRequest
	var payload []byte
	var traceCount, spanCount int
	var used int64
	var combined otlp.Request
	for _, candidate := range e.queue {
		if len(batch) >= e.cfg.MaxBatchRequests || (len(batch) > 0 && traceCount+candidate.traces > e.cfg.MaxBatchTraces) || (len(batch) > 0 && spanCount+candidate.spans > e.cfg.MaxBatchSpans) {
			break
		}
		var decoded otlp.Request
		if err := json.Unmarshal(candidate.json, &decoded); err != nil {
			// Submit only stores JSON produced by json.Marshal, so this is an
			// invariant guard. Dropping one malformed item avoids wedging drain.
			batch = append(batch, candidate)
			used += candidate.bytes
			continue
		}
		merged := otlp.Request{ResourceSpans: append(append([]otlp.ResourceSpans(nil), combined.ResourceSpans...), decoded.ResourceSpans...)}
		candidatePayload, err := json.Marshal(merged)
		if err != nil || (len(batch) > 0 && int64(len(candidatePayload)) > e.cfg.MaxBatchBytes) {
			break
		}
		batch = append(batch, candidate)
		combined = merged
		payload = candidatePayload
		traceCount += candidate.traces
		spanCount += candidate.spans
		used += candidate.bytes
	}
	if len(batch) == 0 {
		// Queue invariants guarantee the first item fits on the wire.
		candidate := e.queue[0]
		batch = []queuedRequest{candidate}
		payload = candidate.json
		traceCount, spanCount, used = candidate.traces, candidate.spans, candidate.bytes
	}
	e.queue = append([]queuedRequest(nil), e.queue[len(batch):]...)
	e.queueSize -= used
	e.stats.QueuedRequests = len(e.queue)
	e.stats.QueuedBytes = e.queueSize
	return batch, payload, traceCount, spanCount
}

func (e *Exporter) sendWithRetry(parent context.Context, body []byte, spans int) (uint64, error) {
	var lastErr error
	for attempt := 0; attempt <= e.cfg.Retries; attempt++ {
		if parent.Err() != nil {
			return 0, parent.Err()
		}
		e.incrementAttempts(attempt > 0)
		ctx, cancel := context.WithTimeout(parent, e.cfg.Timeout)
		req, err := http.NewRequestWithContext(ctx, http.MethodPost, e.cfg.Endpoint, bytes.NewReader(body))
		if err == nil {
			req.Header.Set("Content-Type", "application/json")
			req.Header.Set("Accept", "application/json")
			var resp *http.Response
			resp, err = e.client.Do(req)
			if err == nil {
				responseBody, readErr := io.ReadAll(io.LimitReader(resp.Body, maxResponseBytes+1))
				_ = resp.Body.Close()
				if resp.StatusCode >= 200 && resp.StatusCode < 300 {
					cancel()
					if readErr != nil {
						return 0, fmt.Errorf("read upstream OTLP response: %w", readErr)
					}
					if len(responseBody) > maxResponseBytes {
						return 0, fmt.Errorf("upstream OTLP response exceeds %d bytes", maxResponseBytes)
					}
					rejected, parseErr := parsePartialSuccess(responseBody)
					if parseErr != nil {
						return 0, parseErr
					}
					if rejected > uint64(spans) {
						rejected = uint64(spans)
					}
					return rejected, nil
				}
				err = fmt.Errorf("upstream returned HTTP %d", resp.StatusCode)
				if !retryableStatus(resp.StatusCode) {
					cancel()
					return 0, err
				}
			}
		}
		cancel()
		lastErr = err
		if attempt == e.cfg.Retries || parent.Err() != nil {
			break
		}
		if !retryableError(err) {
			break
		}
		if !e.waitBackoff(parent, attempt) {
			return 0, parent.Err()
		}
	}
	return 0, lastErr
}

const maxResponseBytes = 64 << 10

// parsePartialSuccess tolerates standard OTLP empty responses and `{}` while
// rejecting malformed acknowledgements whose partial acceptance is unknown.
func parsePartialSuccess(body []byte) (uint64, error) {
	if len(bytes.TrimSpace(body)) == 0 {
		return 0, nil
	}
	trimmed := bytes.TrimSpace(body)
	if len(trimmed) == 0 || trimmed[0] != '{' {
		return 0, errors.New("upstream returned a non-object OTLP response")
	}
	var response struct {
		PartialSuccess *struct {
			RejectedSpans json.RawMessage `json:"rejectedSpans"`
		} `json:"partialSuccess"`
	}
	if err := json.Unmarshal(body, &response); err != nil {
		return 0, fmt.Errorf("decode upstream OTLP response: %w", err)
	}
	if response.PartialSuccess == nil || len(response.PartialSuccess.RejectedSpans) == 0 || string(response.PartialSuccess.RejectedSpans) == "null" {
		return 0, nil
	}
	value := strings.TrimSpace(string(response.PartialSuccess.RejectedSpans))
	if len(value) >= 2 && value[0] == '"' && value[len(value)-1] == '"' {
		value = value[1 : len(value)-1]
	}
	rejected, err := strconv.ParseUint(value, 10, 64)
	if err != nil {
		return 0, fmt.Errorf("decode upstream rejectedSpans: %w", err)
	}
	return rejected, nil
}

func (e *Exporter) incrementAttempts(retry bool) {
	e.mu.Lock()
	e.stats.Attempts++
	if retry {
		e.stats.RetryAttempts++
	}
	e.mu.Unlock()
}

func (e *Exporter) waitBackoff(ctx context.Context, attempt int) bool {
	delay := e.cfg.Backoff
	for i := 0; i < attempt && delay < time.Second; i++ {
		delay *= 2
	}
	if delay > time.Second {
		delay = time.Second
	}
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-timer.C:
		return true
	case <-ctx.Done():
		return false
	}
}

func retryableStatus(status int) bool {
	return status == http.StatusRequestTimeout || status == http.StatusTooManyRequests || status >= 500
}

func retryableError(err error) bool {
	return err != nil && !errors.Is(err, context.Canceled)
}

func countSpans(req otlp.Request) int {
	n := 0
	for _, resource := range req.ResourceSpans {
		for _, scope := range resource.ScopeSpans {
			n += len(scope.Spans)
		}
	}
	return n
}

func countTraces(req otlp.Request) int {
	ids := make(map[string]struct{})
	for _, resource := range req.ResourceSpans {
		for _, scope := range resource.ScopeSpans {
			for _, span := range scope.Spans {
				ids[span.TraceID] = struct{}{}
			}
		}
	}
	return len(ids)
}
