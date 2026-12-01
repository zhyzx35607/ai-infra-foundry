package resolver

import (
	"context"
	"errors"
	"sync"
	"sync/atomic"
	"time"
)

type Config struct {
	CacheCapacity int
	MaxRetries    int
}

type ResolverStats struct {
	Coalesced, UpstreamAttempts, UpstreamFailures uint64
	UpstreamLatency                               time.Duration
}

type flight struct {
	done     chan struct{}
	response Response
	err      error
}

// Resolver combines an LRU response cache, request coalescing, and bounded
// sequential retries over the configured upstreams.
type Resolver struct {
	cache      *Cache
	upstreams  []Upstream
	maxRetries int
	mu         sync.Mutex
	flights    map[Query]*flight
	coalesced  atomic.Uint64
	attempts   atomic.Uint64
	failures   atomic.Uint64
	latency    atomic.Int64
}

func New(config Config, upstreams ...Upstream) *Resolver {
	retries := config.MaxRetries
	if retries < 0 {
		retries = 0
	}
	return &Resolver{cache: NewCache(config.CacheCapacity), upstreams: append([]Upstream(nil), upstreams...), maxRetries: retries, flights: make(map[Query]*flight)}
}

func (r *Resolver) Resolve(ctx context.Context, query Query) (Response, error) {
	canonical, err := query.Canonical()
	if err != nil {
		return Response{}, err
	}
	if ctx == nil {
		return Response{}, errors.New("nil context")
	}
	if response, ok := r.cache.get(canonical, time.Now()); ok {
		return response, nil
	}
	r.mu.Lock()
	if current := r.flights[canonical]; current != nil {
		r.coalesced.Add(1)
		r.mu.Unlock()
		select {
		case <-current.done:
			return cloneResponse(current.response), current.err
		case <-ctx.Done():
			return Response{}, ctx.Err()
		}
	}
	current := &flight{done: make(chan struct{})}
	r.flights[canonical] = current
	r.mu.Unlock()
	response, resolveErr := r.exchange(ctx, canonical)
	if resolveErr == nil {
		if ttl, ok := response.cacheTTL(); ok {
			r.cache.put(canonical, response, ttl, time.Now())
		}
	}
	r.mu.Lock()
	current.response = cloneResponse(response)
	current.err = resolveErr
	delete(r.flights, canonical)
	close(current.done)
	r.mu.Unlock()
	return response, resolveErr
}

func (r *Resolver) exchange(ctx context.Context, query Query) (Response, error) {
	if len(r.upstreams) == 0 {
		return Response{}, ErrNoUpstreams
	}
	var lastErr error
	totalAttempts := r.maxRetries + 1
	for attempt := 0; attempt < totalAttempts; attempt++ {
		upstream := r.upstreams[attempt%len(r.upstreams)]
		if err := ctx.Err(); err != nil {
			return Response{}, err
		}
		started := time.Now()
		r.attempts.Add(1)
		response, err := upstream.Exchange(ctx, query)
		r.latency.Add(int64(time.Since(started)))
		if err == nil {
			return response, nil
		}
		r.failures.Add(1)
		lastErr = err
		if ctx.Err() != nil {
			return Response{}, ctx.Err()
		}
	}
	return Response{}, lastErr
}

func (r *Resolver) CacheStats() CacheStats { return r.cache.Stats() }
func (r *Resolver) Stats() ResolverStats {
	return ResolverStats{Coalesced: r.coalesced.Load(), UpstreamAttempts: r.attempts.Load(), UpstreamFailures: r.failures.Load(), UpstreamLatency: time.Duration(r.latency.Load())}
}

var _ = sync.Once{}
