// Package resolver implements a small, dependency-free DNS cache and resolver core.
package resolver

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"
)

var (
	ErrInvalidQuery = errors.New("invalid DNS query")
	ErrNoUpstreams  = errors.New("no upstreams configured")
)

// Query identifies one DNS question. Name comparison is case-insensitive and
// ignores one trailing root dot.
type Query struct {
	Name  string
	Type  uint16
	Class uint16
}

func (q Query) Canonical() (Query, error) {
	name := strings.TrimSuffix(strings.TrimSpace(q.Name), ".")
	name = strings.ToLower(name)
	if name == "" || len(name) > 253 || q.Type == 0 || q.Class == 0 {
		return Query{}, ErrInvalidQuery
	}
	for _, label := range strings.Split(name, ".") {
		if label == "" || len(label) > 63 || strings.HasPrefix(label, "-") || strings.HasSuffix(label, "-") {
			return Query{}, ErrInvalidQuery
		}
		for _, r := range label {
			if !(r >= 'a' && r <= 'z' || r >= '0' && r <= '9' || r == '-') {
				return Query{}, ErrInvalidQuery
			}
		}
	}
	return Query{Name: name + ".", Type: q.Type, Class: q.Class}, nil
}

// Record is an answer, authority, or additional DNS resource record.
type Record struct {
	Name  string
	Type  uint16
	Class uint16
	TTL   uint32
	Data  string
	SOA   *SOA
}

// SOA carries the minimum field used by RFC 2308 negative caching.
type SOA struct {
	Minimum uint32
}

// Response represents an upstream DNS result. NXDomain marks a negative
// answer. Other negative answers are represented by empty Answers and an SOA
// authority record (NODATA).
type Response struct {
	Answers    []Record
	Authority  []Record
	Additional []Record
	NXDomain   bool
}

// Upstream resolves a DNS question.
type Upstream interface {
	Exchange(context.Context, Query) (Response, error)
}

// UpstreamFunc adapts a function to Upstream.
type UpstreamFunc func(context.Context, Query) (Response, error)

func (f UpstreamFunc) Exchange(ctx context.Context, q Query) (Response, error) { return f(ctx, q) }

func (r Response) cacheTTL() (time.Duration, bool) {
	if len(r.Answers) > 0 {
		min := r.Answers[0].TTL
		for _, rr := range r.Answers[1:] {
			if rr.TTL < min {
				min = rr.TTL
			}
		}
		return time.Duration(min) * time.Second, min > 0
	}
	var ttl uint32
	found := false
	for _, rr := range r.Authority {
		if rr.Type != 6 || rr.SOA == nil {
			continue
		}
		candidate := rr.TTL
		if rr.SOA.Minimum < candidate {
			candidate = rr.SOA.Minimum
		}
		if !found || candidate < ttl {
			ttl, found = candidate, true
		}
	}
	return time.Duration(ttl) * time.Second, found && ttl > 0
}

func (q Query) String() string { return fmt.Sprintf("%s/%d/%d", q.Name, q.Type, q.Class) }

func cloneResponse(r Response) Response {
	out := r
	out.Answers = append([]Record(nil), r.Answers...)
	out.Authority = append([]Record(nil), r.Authority...)
	out.Additional = append([]Record(nil), r.Additional...)
	for _, records := range [][]Record{out.Answers, out.Authority, out.Additional} {
		for i := range records {
			if records[i].SOA != nil {
				soa := *records[i].SOA
				records[i].SOA = &soa
			}
		}
	}
	return out
}

func remainingResponse(r Response, age time.Duration) Response {
	out := cloneResponse(r)
	seconds := uint32(age / time.Second)
	for _, records := range [][]Record{out.Answers, out.Authority, out.Additional} {
		for i := range records {
			if records[i].TTL > seconds {
				records[i].TTL -= seconds
			} else {
				records[i].TTL = 0
			}
		}
	}
	return out
}

var _ = time.Time{}
